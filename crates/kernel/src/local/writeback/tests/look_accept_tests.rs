//! Independent acceptance tests for L9CK2R (`Writer::look_only`, `mark_discarded`,
//! `is_leftover_journal_dir`, crash recovery, and adversarial journal directory shapes).

use super::*;
use crate::local::journal::{JOURNAL_VERSION, Journal, JournalState, OpKind, OpStatus, Phase};
use crate::local::writeback::{CrashPoint, UNREADABLE, is_leftover_journal_dir};
use crate::util::test_dir;

type SnapshotEntry = (String, &'static str, u64, bool, std::time::SystemTime, Option<Vec<u8>>);

/// Full per-entry snapshot of a folder: `(rel, kind, len, readonly, mtime, bytes)`.
fn full_snapshot(root: &Path) -> Vec<SnapshotEntry> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            let ro = meta.permissions().readonly();
            let mtime = meta.modified().unwrap();
            if meta.file_type().is_symlink() {
                out.push((rel, "l", 0, ro, mtime, None));
            } else if meta.is_dir() {
                out.push((rel, "d", 0, ro, mtime, None));
                stack.push(p);
            } else {
                let bytes = fs::read(&p).unwrap();
                out.push((rel, "f", meta.len(), ro, mtime, Some(bytes)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn dir_inventory(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let kind = if p.is_dir() { "d" } else { "f" };
            out.push(format!("{kind}:{rel}"));
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

// Item 2: `look_only` across every change kind (Add, Modify+keep_replaced, Delete+prune_dirs,
// Rename=Delete+Add, Chmod, file-becomes-dir -> ParentIsFile, dir-becomes-file -> NotRegularFile)
// leaves user folder (every byte, readonly bit, mtime, root mtime), journal_root, and replaced_dir
// completely unchanged.
#[test]
fn item2_look_only_all_change_kinds_touches_nothing_on_disk() {
    let root = test_dir("acc-look-all-root");
    let data = test_dir("acc-look-all-data");
    let src = test_dir("acc-look-all-src");
    let replaced = test_dir("acc-look-all-replaced");

    // Existing files for Modify, Delete, Rename, Chmod, ReadOnly, and file-becomes-dir.
    let h_mod = write_file(&root, "mod.txt", b"old-mod");
    let h_del = write_file(&root, "prune_me/del.txt", b"old-del");
    let h_ren = write_file(&root, "ren_old.txt", b"ren-body");
    let h_chmod = write_file(&root, "script.sh", b"#!/bin/sh\necho hi\n");
    let h_ro = write_file(&root, "ro.txt", b"old-ro");
    write_file(&root, "file_now", b"i-am-a-file");
    fs::create_dir_all(root.join("dir_now")).unwrap();

    // Mark ro.txt readonly.
    let mut perms = fs::metadata(root.join("ro.txt")).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(root.join("ro.txt"), perms).unwrap();

    let (s_add, nh_add) = write_src(&src, "add", b"new-add");
    let (s_add_dir, nh_add_dir) = write_src(&src, "add_dir", b"new-in-dir");
    let (s_mod, nh_mod) = write_src(&src, "mod", b"new-mod");
    let (s_ren, nh_ren) = write_src(&src, "ren", b"ren-body");
    let (s_ro, nh_ro) = write_src(&src, "ro", b"new-ro");
    let (s_f2d, nh_f2d) = write_src(&src, "f2d", b"child-under-file");
    let (s_d2f, nh_d2f) = write_src(&src, "d2f", b"replace-dir-with-file");

    // Plan A: Add, Add-in-new-dir, Modify (with keep_replaced), Delete (with prune_dirs),
    // Rename (Delete+Add), Chmod, ReadOnly, File->Dir (ParentIsFile).
    let mut c_mod = mk_modify("mod.txt", h_mod, s_mod, nh_mod);
    c_mod.keep_replaced = true;
    let mut req_a = mk_req(
        "wb-all-a-look",
        &root,
        vec![
            mk_add("added.txt", s_add, nh_add),
            mk_add("newdir/nested/in.txt", s_add_dir, nh_add_dir),
            c_mod,
            mk_delete("prune_me/del.txt", h_del),
            mk_delete("ren_old.txt", h_ren),
            mk_add("ren_new.txt", s_ren, nh_ren),
            mk_chmod("script.sh", h_chmod, MODE_FILE, MODE_EXEC),
            mk_modify("ro.txt", h_ro, s_ro, nh_ro),
            mk_add("file_now/child.txt", s_f2d, nh_f2d),
        ],
    );
    req_a.new_dirs.insert("newdir".into());
    req_a.new_dirs.insert("newdir/nested".into());
    req_a.prune_dirs.push("prune_me".into());
    req_a.replaced_dir = Some(replaced.clone());

    let snap_before = full_snapshot(&root);
    let root_mtime_before = fs::metadata(&root).unwrap().modified().unwrap();
    let j_before = dir_inventory(&data);
    let r_before = dir_inventory(&replaced);

    let hooks = TestHooks {
        before_probe_link: Some(Arc::new(|d, p| panic!("look_only must never probe hard links: {d} {p:?}"))),
        ..Default::default()
    };
    let out_a = writer(hooks.clone()).look_only(&data, &req_a).unwrap();
    match out_a {
        Outcome::Conflicts(ref cs) => {
            assert_eq!(cs.len(), 2, "expected ReadOnly + ParentIsFile conflicts: {cs:?}");
            assert!(cs.iter().any(|c| c.path == "ro.txt" && c.reason == ConflictReason::ReadOnly));
            assert!(cs.iter().any(|c| c.path == "file_now/child.txt" && matches!(c.reason, ConflictReason::ParentIsFile(_))));
        }
        other => panic!("unexpected outcome for plan A: {other:?}"),
    }

    assert_eq!(full_snapshot(&root), snap_before, "user folder changed after look_only plan A");
    assert_eq!(fs::metadata(&root).unwrap().modified().unwrap(), root_mtime_before, "root mtime changed");
    assert_eq!(dir_inventory(&data), j_before, "journal root not clean after look_only plan A");
    assert_eq!(dir_inventory(&replaced), r_before, "replaced dir touched after look_only plan A");
    assert_no_tmp(&root);

    // Plan B: Dir->File (`dir_now` is currently a directory, member adds regular file `dir_now`).
    let req_b = mk_req("wb-all-b-look", &root, vec![mk_add("dir_now", s_d2f, nh_d2f)]);
    let out_b = writer(hooks).look_only(&data, &req_b).unwrap();
    assert!(
        matches!(out_b, Outcome::Refused(ref rs) if rs.iter().any(|r| r.path == "dir_now" && r.reason == RefusalReason::NotRegularFile)),
        "expected NotRegularFile refusal for dir->file: {out_b:?}"
    );
    assert_eq!(full_snapshot(&root), snap_before, "user folder changed after look_only plan B");
    assert_eq!(dir_inventory(&data), j_before, "journal root not clean after look_only plan B");

    // Clean up readonly bit for test_dir teardown.
    let mut perms = fs::metadata(root.join("ro.txt")).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(root.join("ro.txt"), perms).unwrap();
}

// Item 3: Kill `look_only` at every reachable step (empty dir, after mark_discarded, after pre/new
// created, after pre/0 captured via `crash_after_pre`, and cleanup failure), and verify Step 0.5/3/4
// CrashPoints are unreachable during `look_only`. Recovery cleans all leftovers with zero `Recovered`
// entries, user folder stays untouched, and subsequent real `apply` succeeds.
#[test]
fn item3_look_only_crash_points_and_recovery() {
    let root = test_dir("acc-look-crash-root");
    let data = test_dir("acc-look-crash-data");
    let src = test_dir("acc-look-crash-src");

    let h_a = write_file(&root, "a.txt", b"old-a");
    let (s_a, nh_a) = write_src(&src, "a", b"new-a");
    let snap_before = full_snapshot(&root);

    // 1. Verify none of the Step 0.5 / Step 3 / Step 4 CrashPoints are reached during `look_only`.
    let unreachable_points = [
        CrashPoint::AfterProbeLinked(0),
        CrashPoint::AfterJournal,
        CrashPoint::AfterDirRecorded,
        CrashPoint::AfterStaged(0),
        CrashPoint::AfterMovedAside(0),
        CrashPoint::AfterPlaced(0),
        CrashPoint::InRevert(0),
        CrashPoint::BeforePutBack(0),
        CrashPoint::AfterOp(0),
        CrashPoint::BeforeFinish,
        CrashPoint::InRollbackAfter(0),
    ];
    for (i, cp) in unreachable_points.into_iter().enumerate() {
        let req = mk_req(&format!("wb-cp-{i}-look"), &root, vec![mk_modify("a.txt", h_a.clone(), s_a.clone(), nh_a.clone())]);
        let hooks = TestHooks { crash: Some(cp), ..Default::default() };
        let out = writer(hooks).look_only(&data, &req).unwrap();
        assert_eq!(out, Outcome::Conflicts(Vec::new()), "CrashPoint {cp:?} must not trigger in look_only");
        assert!(!data.join(format!("wb-cp-{i}-look")).exists());
    }

    // 2. Kill right after `create_own_dir` (empty dir, before `mark_discarded`).
    let d_empty = data.join("wb-kill-empty-look");
    fs::create_dir_all(&d_empty).unwrap();
    assert!(is_leftover_journal_dir(&d_empty));

    // 3. Kill right after `mark_discarded` (only `journal.discarded`, before `pre/`/`new/`).
    let d_marked = data.join("wb-kill-marked-look");
    fs::create_dir_all(&d_marked).unwrap();
    fs::write(d_marked.join("journal.discarded"), b"").unwrap();
    assert!(is_leftover_journal_dir(&d_marked));

    // 4. Kill right after `pre/` and `new/` created (empty subdirs + `journal.discarded`).
    let d_dirs = data.join("wb-kill-dirs-look");
    fs::create_dir_all(d_dirs.join("pre")).unwrap();
    fs::create_dir_all(d_dirs.join("new")).unwrap();
    fs::write(d_dirs.join("journal.discarded"), b"").unwrap();
    assert!(is_leftover_journal_dir(&d_dirs));

    // 5. Real `look_only` killed via `crash_after_pre` (has `pre/0` + `journal.discarded`).
    let req_pre = mk_req("wb-kill-pre-look", &root, vec![mk_modify("a.txt", h_a.clone(), s_a.clone(), nh_a.clone())]);
    let err_pre = writer(TestHooks { crash_after_pre: true, ..Default::default() }).look_only(&data, &req_pre);
    assert!(matches!(err_pre, Err(WritebackError::Journal(_))), "{err_pre:?}");
    let d_pre = data.join("wb-kill-pre-look");
    assert!(d_pre.join("pre/0").is_file() && d_pre.join("journal.discarded").is_file() && !d_pre.join("journal.json").exists());

    // 6. Real `look_only` killed during cleanup (`fail_cleanup_stage`).
    let req_clean = mk_req("wb-kill-clean-look", &root, vec![mk_modify("a.txt", h_a.clone(), s_a.clone(), nh_a.clone())]);
    let err_clean = writer(TestHooks {
        fail_cleanup_stage: Some(Arc::new(|_| Some(io::Error::new(io::ErrorKind::PermissionDenied, "locked")))),
        ..Default::default()
    })
    .look_only(&data, &req_clean);
    assert!(matches!(err_clean, Err(WritebackError::Unfinished { .. })), "{err_clean:?}");
    let d_clean = data.join("wb-kill-clean-look");
    assert!(d_clean.join("journal.discarded").is_file() && !d_clean.join("journal.json").exists());

    // Recovery cleans all 5 leftover dirs with ZERO recovery records.
    let recovered = plain_writer().recover_each(&data, |_| true).unwrap();
    assert!(recovered.is_empty(), "leftover look dirs must produce no recovery record: {recovered:?}");
    assert!(dir_inventory(&data).is_empty(), "all leftover look dirs must be removed: {:?}", dir_inventory(&data));
    assert_eq!(full_snapshot(&root), snap_before, "user folder must be untouched");

    // Subsequent real `apply` succeeds normally.
    let applied = plain_writer().apply(&data, &mk_req("wb-real-after-look", &root, vec![mk_modify("a.txt", h_a, s_a, nh_a)])).unwrap();
    assert!(matches!(applied, Outcome::Applied(_)), "{applied:?}");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new-a");
}

// Item 4 (C): Adversarial `is_leftover_journal_dir` and `recover_each` matrix.
#[test]
fn item4_c_adversarial_is_leftover_journal_dir_and_recover_each() {
    let root = test_dir("acc-c-root");
    let data = test_dir("acc-c-data");
    let h_a = write_file(&root, "a.txt", b"old-a");

    // Case 1: `journal.discarded` (file) + non-empty `pre/0`, NO `journal.json` -> leftover=true, deleted.
    {
        let jdir = data.join("case1-marked-pre");
        fs::create_dir_all(jdir.join("pre")).unwrap();
        fs::write(jdir.join("pre/0"), b"old-a").unwrap();
        fs::write(jdir.join("journal.discarded"), b"").unwrap();
        assert!(is_leftover_journal_dir(&jdir));
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert!(res.is_empty(), "case 1: {res:?}");
        assert!(!jdir.exists(), "case 1 should be deleted");
    }

    // Case 2a: REAL valid `journal.json` (Prepared) + `journal.discarded` + `pre/0` -> leftover=false,
    // NEVER deleted, recovered normally!
    {
        let jdir = data.join("case2a-real-journal-and-mark");
        fs::create_dir_all(jdir.join("pre")).unwrap();
        fs::write(jdir.join("pre/0"), b"old-a").unwrap();
        fs::write(jdir.join("journal.discarded"), b"").unwrap();
        let j = Journal {
            version: JOURNAL_VERSION,
            id: "case2a-real-journal-and-mark".into(),
            root: root.clone(),
            root_identity: None,
            algo: "sha1".into(),
            state: JournalState::Prepared,
            created_at_ms: 1_766_217_600_000,
            planned_dirs: vec![],
            created_dirs: vec![],
            probes: vec![],
            ops: vec![crate::local::journal::JournalOp {
                path: "a.txt".into(),
                kind: OpKind::Delete,
                old_hash: Some(h_a.clone()),
                new_hash: None,
                old_mode: Some(MODE_FILE),
                new_mode: None,
                tmp: format!("{TMP_PREFIX}{}.tmp", "a".repeat(32)),
                old: format!("{TMP_PREFIX}{}.old", "b".repeat(32)),
                rtmp: format!("{TMP_PREFIX}{}.tmp", "c".repeat(32)),
                pre: Some("pre/0".into()),
                post: None,
                replaced: false,
                status: OpStatus::Pending,
                phase: Phase::D0,
                dir: crate::local::journal::Direction::Forward,
                rescued: vec![],
                by_rename: false,
                mark: None,
                left: vec![],
                away: Default::default(),
                end: None,
                traits: Default::default(),
            }],
            outcome: None,
        };
        crate::local::journal::write(&jdir, &j).unwrap();
        assert!(!is_leftover_journal_dir(&jdir), "case 2a: real journal.json must NEVER be leftover");
        // Recover with wanted=false (restore direction) so a.txt stays untouched.
        let res = plain_writer().recover_each(&data, |_| false).unwrap();
        assert_eq!(res.len(), 1, "case 2a must be recovered, not discarded: {res:?}");
        assert!(res[0].1.is_ok(), "case 2a recovery must succeed: {:?}", res[0].1);
        assert!(jdir.join("journal.json").is_file(), "case 2a journal.json must stay on disk");
        fs::remove_dir_all(&jdir).unwrap();
    }

    // Case 2b: CORRUPT `journal.json` + `journal.discarded` + `pre/0` -> leftover=false, UNREADABLE, NOT deleted!
    {
        let jdir = data.join("case2b-corrupt-journal-and-mark");
        fs::create_dir_all(jdir.join("pre")).unwrap();
        fs::write(jdir.join("pre/0"), b"old-a").unwrap();
        fs::write(jdir.join("journal.json"), b"{not valid json").unwrap();
        fs::write(jdir.join("journal.discarded"), b"").unwrap();
        assert!(!is_leftover_journal_dir(&jdir), "case 2b: any journal.json must block leftover");
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert_eq!(res.len(), 1);
        assert!(matches!(res[0].1, Err(WritebackError::Journal(ref w)) if w == UNREADABLE), "case 2b: {:?}", res[0].1);
        assert!(jdir.join("pre/0").is_file(), "case 2b must NOT be deleted");
        fs::remove_dir_all(&jdir).unwrap();
    }

    // Case 3: `journal.discarded` is a DIRECTORY -> leftover=false, UNREADABLE, NOT deleted!
    {
        let jdir = data.join("case3-mark-is-dir");
        fs::create_dir_all(jdir.join("journal.discarded")).unwrap();
        assert!(!is_leftover_journal_dir(&jdir), "case 3: directory mark must NOT be leftover");
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert_eq!(res.len(), 1);
        assert!(matches!(res[0].1, Err(WritebackError::Journal(ref w)) if w == UNREADABLE), "case 3: {:?}", res[0].1);
        assert!(jdir.exists(), "case 3 must NOT be deleted");
        fs::remove_dir_all(&jdir).unwrap();
    }

    // Case 4: `journal.discarded` is a SYMLINK (file symlink if permitted; dir link/junction always).
    {
        let target_dir = test_dir("acc-c-link-target");
        let target_file = target_dir.join("real.txt");
        fs::write(&target_file, b"keep-me").unwrap();

        // 4a: directory junction / symlink for `journal.discarded`
        let jdir_d = data.join("case4a-mark-is-dirlink");
        fs::create_dir_all(&jdir_d).unwrap();
        make_dir_link(&jdir_d.join("journal.discarded"), &target_dir);
        assert!(!is_leftover_journal_dir(&jdir_d), "case 4a: dir symlink/junction mark must NOT be leftover");
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert_eq!(res.len(), 1);
        assert!(matches!(res[0].1, Err(WritebackError::Journal(ref w)) if w == UNREADABLE));
        assert!(target_file.is_file(), "case 4a must NOT touch link target");
        let _ = fs::remove_dir(jdir_d.join("journal.discarded"));
        let _ = fs::remove_dir_all(&jdir_d);

        // 4b: file symlink for `journal.discarded` (on Windows may require Developer Mode / SeCreateSymbolicLinkPrivilege)
        let jdir_f = data.join("case4b-mark-is-filelink");
        fs::create_dir_all(&jdir_f).unwrap();
        #[cfg(windows)]
        let link_res = std::os::windows::fs::symlink_file(&target_file, jdir_f.join("journal.discarded"));
        #[cfg(unix)]
        let link_res = std::os::unix::fs::symlink(&target_file, jdir_f.join("journal.discarded"));
        match link_res {
            Ok(()) => {
                assert!(!is_leftover_journal_dir(&jdir_f), "case 4b: file symlink mark must NOT be leftover");
                let res = plain_writer().recover_each(&data, |_| true).unwrap();
                assert_eq!(res.len(), 1);
                assert!(matches!(res[0].1, Err(WritebackError::Journal(ref w)) if w == UNREADABLE));
                assert!(target_file.is_file(), "case 4b must NOT touch link target");
            }
            Err(e) => {
                eprintln!("INFO: file symlink skipped on this Windows host: {e}");
            }
        }
        let _ = fs::remove_dir_all(&jdir_f);
    }

    // Case 5: ONLY `journal.discarded` (regular file), nothing else -> leftover=true, deleted.
    {
        let jdir = data.join("case5-only-mark");
        fs::create_dir_all(&jdir).unwrap();
        fs::write(jdir.join("journal.discarded"), b"").unwrap();
        assert!(is_leftover_journal_dir(&jdir));
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert!(res.is_empty(), "case 5: {res:?}");
        assert!(!jdir.exists(), "case 5 should be deleted");
    }

    // Case 6: `journal.discarded` + `journal.json.tmp` (and unique tmp), NO `journal.json` -> leftover=true, deleted.
    {
        let jdir = data.join("case6-mark-and-tmp");
        fs::create_dir_all(&jdir).unwrap();
        fs::write(jdir.join("journal.discarded"), b"").unwrap();
        fs::write(jdir.join("journal.json.tmp"), b"partial").unwrap();
        fs::write(jdir.join("journal.json.123-1-0123456789ab.tmp"), b"partial2").unwrap();
        assert!(is_leftover_journal_dir(&jdir));
        let res = plain_writer().recover_each(&data, |_| true).unwrap();
        assert!(res.is_empty(), "case 6: {res:?}");
        assert!(!jdir.exists(), "case 6 should be deleted");
    }
}

// L9CK2R4 #4 (M4): `look_only` with `keep_replaced = true` must never write anything under
// `replaced_dir`, even when cleanup fails (`fail_cleanup_stage`) or crashes mid-way (`crash_after_pre`).
#[test]
fn m4_look_only_keep_replaced_leaves_replaced_dir_empty_on_cleanup_fail_and_crash() {
    let root = test_dir("l9ck2r4-m4-root");
    let data = test_dir("l9ck2r4-m4-data");
    let src = test_dir("l9ck2r4-m4-src");
    let replaced = test_dir("l9ck2r4-m4-replaced");

    let h_a = write_file(&root, "a.txt", b"old-a");
    let (s_a, nh_a) = write_src(&src, "a", b"new-a");

    let make_req = |id: &str| {
        let mut ch = mk_modify("a.txt", h_a.clone(), s_a.clone(), nh_a.clone());
        ch.keep_replaced = true;
        let mut req = mk_req(id, &root, vec![ch]);
        req.replaced_dir = Some(replaced.clone());
        req
    };

    // Case 1: cleanup fails (`fail_cleanup_stage`) — if `!only_look` were dropped, `replaced/<id>`
    // would be created before cleanup and left behind when cleanup aborts.
    let err_clean = writer(TestHooks {
        fail_cleanup_stage: Some(Arc::new(|_| Some(io::Error::new(io::ErrorKind::PermissionDenied, "cleanup blocked")))),
        ..Default::default()
    })
    .look_only(&data, &make_req("wb-m4-clean-look"));
    assert!(matches!(err_clean, Err(WritebackError::Unfinished { .. })), "{err_clean:?}");
    assert!(dir_inventory(&replaced).is_empty(), "look_only must never write replaced/ on cleanup fail: {:?}", dir_inventory(&replaced));

    // Case 2: killed mid-way (`crash_after_pre`).
    let err_crash = writer(TestHooks { crash_after_pre: true, ..Default::default() }).look_only(&data, &make_req("wb-m4-crash-look"));
    assert!(matches!(err_crash, Err(WritebackError::Journal(_))), "{err_crash:?}");
    assert!(dir_inventory(&replaced).is_empty(), "look_only must never write replaced/ on mid crash: {:?}", dir_inventory(&replaced));
}
