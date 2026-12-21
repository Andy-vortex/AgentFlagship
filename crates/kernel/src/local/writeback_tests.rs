use super::*;
use crate::local::journal::{self, JournalState, OpKind, OpStatus, Phase, blob_id_bytes, blob_id_file};
use crate::util::test_dir;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn fast_tuning(ignore_case: Option<bool>) -> Tuning {
    Tuning { busy_delay: Duration::from_millis(1), busy_retries: 3, ignore_case }
}

fn writer(hooks: TestHooks) -> Writer {
    Writer::with_test_tuning(fast_tuning(None), hooks)
}

fn plain_writer() -> Writer {
    writer(TestHooks::default())
}

fn write_src(dir: &Path, name: &str, bytes: &[u8]) -> (PathBuf, String) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, bytes).unwrap();
    (p, blob_id_bytes(bytes))
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) -> String {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, bytes).unwrap();
    blob_id_bytes(bytes)
}

fn mk_add(path: &str, src: PathBuf, hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Add,
        old_hash: None,
        new_hash: Some(hash),
        old_mode: None,
        new_mode: Some(MODE_FILE),
        new_source: Some(src),
        keep_replaced: false,
    }
}

fn mk_modify(path: &str, old_hash: String, src: PathBuf, new_hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Modify,
        old_hash: Some(old_hash),
        new_hash: Some(new_hash),
        old_mode: Some(MODE_FILE),
        new_mode: Some(MODE_FILE),
        new_source: Some(src),
        keep_replaced: false,
    }
}

fn mk_delete(path: &str, old_hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Delete,
        old_hash: Some(old_hash),
        new_hash: None,
        old_mode: Some(MODE_FILE),
        new_mode: None,
        new_source: None,
        keep_replaced: false,
    }
}

fn mk_chmod(path: &str, hash: String, old_mode: u32, new_mode: u32) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Chmod,
        old_hash: Some(hash.clone()),
        new_hash: Some(hash),
        old_mode: Some(old_mode),
        new_mode: Some(new_mode),
        new_source: None,
        keep_replaced: false,
    }
}

fn mk_req(id: &str, root: &Path, changes: Vec<Change>) -> Request {
    Request {
        id: id.to_string(),
        root: root.to_path_buf(),
        changes,
        new_dirs: BTreeSet::new(),
        allow_sensitive: BTreeSet::new(),
        replaced_dir: None,
        prune_dirs: Vec::new(),
    }
}

/// Recursive snapshot of `root` including directory markers (keyed with trailing `/` and empty bytes)
/// and regular file bytes.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(format!("{rel}@link"), Vec::new());
            } else if meta.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(base, &path, out);
            } else if meta.is_file() {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Assert no entry anywhere under `root` starts with `.agentoffice-`.
fn assert_no_tmp(root: &Path) {
    fn walk(cur: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().starts_with(TMP_PREFIX) {
                found.push(entry.path().to_string_lossy().into_owned());
            }
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    assert!(found.is_empty(), "leftover temporary files: {found:?}");
}

fn busy_error() -> io::Error {
    #[cfg(windows)]
    {
        io::Error::from_raw_os_error(32)
    }
    #[cfg(unix)]
    {
        io::Error::from_raw_os_error(nix::errno::Errno::EBUSY as i32)
    }
}

#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .creation_flags(0x0800_0000)
        .output()
        .expect("cmd mklink /J must run");
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
fn make_dir_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn make_dir_link(link: &Path, target: &Path) {
    make_junction(link, target);
}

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

// L5 rule 4: place_no_clobber falls back to rename only when hard links are unsupported, setting noClobber=false.
#[test]
fn without_hard_links_place_falls_back_to_rename_and_says_so() {
    let root = test_dir("w15h-root");
    let data = test_dir("w15h-data");
    let src_dir = test_dir("w15h-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let req = mk_req("wb_w15h_1", &root, vec![mk_add("a.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm)]);

    let hooks = TestHooks { no_hard_links: true, ..Default::default() };
    let out = writer(hooks).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"newa");
    assert_eq!(fs::read(root.join("m.txt")).unwrap(), b"newm");
    let j = journal::read(&data.join("wb_w15h_1")).unwrap();
    assert!(!j.ops[0].no_clobber);
    assert!(!j.ops[1].no_clobber);
    assert_no_tmp(&root);

    // Second round: permission error (not unsupported) on hard_link must NOT fall back to rename; must roll back as Io error.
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
                attempts_c.fetch_add(1, Ordering::SeqCst);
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
        let out = plain_writer().apply(&data, &req1).unwrap();
        assert_eq!(out, Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec![] });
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

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Busy { busy: vec!["c.txt".into()], not_restored: vec!["a.txt".into()] });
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

// ---------- Rule 8: Undo and replaced versions ----------

// L5 rule 8: undo_request reverses Add/Modify/Delete and prunes newly created empty dirs.
#[test]
fn undo_reverses_a_write_back() {
    let root = test_dir("w36-root");
    let data = test_dir("w36-data");
    let src_dir = test_dir("w36-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let hd = write_file(&root, "d.txt", b"oldd");
    let before = snapshot(&root);

    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let mut req = mk_req("wb_w36", &root, vec![mk_add("n/new.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm), mk_delete("d.txt", hd)]);
    req.new_dirs.insert("n".into());

    let out = plain_writer().apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert!(root.join("n/new.txt").exists());
    assert!(!root.join("d.txt").exists());

    let undo = undo_request(&data.join("wb_w36"), "u1").unwrap();
    let out_undo = plain_writer().apply(&data, &undo).unwrap();
    assert!(matches!(out_undo, Outcome::Applied(_)));
    assert_eq!(snapshot(&root), before);
    assert!(!root.join("n").exists());
    assert_no_tmp(&root);
}

// L5 rule 8: undo refuses as a whole when the user modified a file since; dropping that op succeeds.
#[test]
fn undo_refuses_whole_when_the_user_changed_a_file_since() {
    let root = test_dir("w37-root");
    let data = test_dir("w37-data");
    let src_dir = test_dir("w37-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let hd = write_file(&root, "d.txt", b"oldd");
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let mut req = mk_req("wb_w37", &root, vec![mk_add("n/new.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm), mk_delete("d.txt", hd)]);
    req.new_dirs.insert("n".into());
    assert!(matches!(plain_writer().apply(&data, &req).unwrap(), Outcome::Applied(_)));

    // User edits m.txt after apply.
    fs::write(root.join("m.txt"), b"user-after").unwrap();
    let after_edit = snapshot(&root);

    let mut undo = undo_request(&data.join("wb_w37"), "u_whole").unwrap();
    let out = plain_writer().apply(&data, &undo).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "m.txt".into(), reason: ConflictReason::Changed }]));
    assert_eq!(snapshot(&root), after_edit);

    // Drop the conflicting entry and re-apply.
    undo.id = "u_partial".into();
    undo.changes.retain(|c| c.path != "m.txt");
    assert!(matches!(plain_writer().apply(&data, &undo).unwrap(), Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("m.txt")).unwrap(), b"user-after");
    assert_eq!(fs::read(root.join("d.txt")).unwrap(), b"oldd");
    assert!(!root.join("n/new.txt").exists());
}

// L5 rule 8: keep_replaced saves the user's current version under replaced_dir before touching root.
#[test]
fn overwrite_saves_the_users_version_first() {
    let root = test_dir("w38-root");
    let data = test_dir("w38-data");
    let src_dir = test_dir("w38-src");

    let h_mine = write_file(&root, "sub/doc.txt", b"mine");
    let (s, nh) = write_src(&src_dir, "s", b"agent-version");
    let mut ch = mk_modify("sub/doc.txt", h_mine, s, nh);
    ch.keep_replaced = true;
    let mut req = mk_req("wb_w38", &root, vec![ch]);
    let replaced_dir = data.join("replaced");
    req.replaced_dir = Some(replaced_dir.clone());

    let expected_replaced = replaced_dir.join("wb_w38/sub/doc.txt");
    let check_path = expected_replaced.clone();
    let checked = Arc::new(Mutex::new(false));
    let checked_c = Arc::clone(&checked);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |_k, _t| {
            assert_eq!(fs::read(&check_path).unwrap(), b"mine");
            *checked_c.lock().unwrap() = true;
        })),
        ..Default::default()
    };

    assert!(matches!(writer(hooks).apply(&data, &req).unwrap(), Outcome::Applied(_)));
    assert!(*checked.lock().unwrap());
    assert_eq!(fs::read(root.join("sub/doc.txt")).unwrap(), b"agent-version");
    assert_eq!(fs::read(&expected_replaced).unwrap(), b"mine");
}

// ---------- Rule 10: Case sensitivity & Unicode ----------

// L5 rule 10: case-colliding paths (including parent directories) are refused on case-insensitive volumes.
#[test]
fn case_collisions_are_refused_on_case_insensitive_volumes() {
    let root = test_dir("w39-root");
    let data = test_dir("w39-data");
    let src_dir = test_dir("w39-src");

    let (s0, nh0) = write_src(&src_dir, "s0", b"readme");
    let (s1, nh1) = write_src(&src_dir, "s1", b"a");
    let (s2, nh2) = write_src(&src_dir, "s2", b"b");
    let dummy = blob_id_bytes(b"old");

    let w_ic = Writer::with_test_tuning(fast_tuning(Some(true)), TestHooks::default());
    let w_cs = Writer::with_test_tuning(fast_tuning(Some(false)), TestHooks::default());

    // Pair 1: Readme.md vs README.md
    let req1 = mk_req("wb_w39_1", &root, vec![mk_add("Readme.md", s0.clone(), nh0.clone()), mk_delete("README.md", dummy.clone())]);
    let out1 = w_ic.apply(&data, &req1).unwrap();
    assert!(matches!(out1, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    let out1_cs = w_cs.apply(&data, &mk_req("wb_w39_1_cs", &root, req1.changes.clone())).unwrap();
    assert!(!matches!(out1_cs, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    // Pair 2: Dir/a vs dir/b (parent directory case collision)
    let mut req2 = mk_req("wb_w39_2", &root, vec![mk_add("Dir/a", s1, nh1), mk_add("dir/b", s2, nh2)]);
    req2.new_dirs.insert("Dir".into());
    req2.new_dirs.insert("dir".into());
    let out2 = w_ic.apply(&data, &req2).unwrap();
    assert!(matches!(out2, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    let mut req2_cs = req2.clone();
    req2_cs.id = "wb_w39_2_cs".into();
    let out2_cs = w_cs.apply(&data, &req2_cs).unwrap();
    assert!(!matches!(out2_cs, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));
}

// L5 rule 10: volume case-sensitivity detection matches the host OS default.
#[test]
fn volume_case_detection_matches_the_platform() {
    let dir = test_dir("w40-case");
    #[cfg(target_os = "windows")]
    assert!(volume_ignores_case(&dir));
    #[cfg(target_os = "macos")]
    assert!(volume_ignores_case(&dir));
    #[cfg(target_os = "linux")]
    assert!(!volume_ignores_case(&dir));
}

// L5 rule 10: filenames are written verbatim without Unicode normalization or case folding.
#[test]
fn names_are_written_exactly_as_given() {
    let root = test_dir("w41-root");
    let data = test_dir("w41-data");
    let src_dir = test_dir("w41-src");

    let nfd = "e\u{0301}.txt";
    let nfc = "caf\u{00e9}.txt";
    let (s0, nh0) = write_src(&src_dir, "s0", b"nfd-bytes");
    let (s1, nh1) = write_src(&src_dir, "s1", b"nfc-bytes");

    let req = mk_req("wb_w41", &root, vec![mk_add(nfd, s0, nh0), mk_add(nfc, s1, nh1)]);
    assert!(matches!(plain_writer().apply(&data, &req).unwrap(), Outcome::Applied(_)));

    let names: BTreeSet<String> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let expected: BTreeSet<String> = [nfd.to_string(), nfc.to_string()].into_iter().collect();
    assert_eq!(names, expected);
    assert_eq!(fs::read(root.join(nfd)).unwrap(), b"nfd-bytes");
    assert_eq!(fs::read(root.join(nfc)).unwrap(), b"nfc-bytes");
}

// ---------- Rule 11: Deterministic crash-injection matrix ----------

// L5 rule 11: exhaustive crash-point matrix across n=1..=3 ops and user edits preserves invariants.
#[test]
fn every_crash_point_leaves_each_file_old_or_new_and_keeps_user_edits() {
    let started = Instant::now();
    let mut lcg: u64 = 0x5eed_cafe_1234_5678;
    let mut next_bytes = |len: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            out.push((lcg >> 33) as u8);
        }
        out
    };

    #[derive(Clone, Copy)]
    enum UserAction {
        None,
        PostCrashWrite(usize),
        BeforePlaceCreate(usize),
    }

    let kinds_all = [OpKind::Add, OpKind::Modify, OpKind::Delete];
    let mut combo_id: usize = 0;

    for n in 1..=3usize {
        let total_kind_combos = 3usize.pow(n as u32);
        for kc in 0..total_kind_combos {
            let mut kinds = Vec::with_capacity(n);
            let mut tmp_kc = kc;
            for _ in 0..n {
                kinds.push(kinds_all[tmp_kc % 3]);
                tmp_kc /= 3;
            }

            let mut crash_points: Vec<Option<CrashPoint>> = vec![None, Some(CrashPoint::AfterJournal), Some(CrashPoint::BeforeFinish)];
            for (k, kind) in kinds.iter().enumerate() {
                if matches!(kind, OpKind::Add | OpKind::Modify) {
                    crash_points.push(Some(CrashPoint::AfterStaged(k)));
                    crash_points.push(Some(CrashPoint::AfterPlaced(k)));
                }
                if matches!(kind, OpKind::Modify | OpKind::Delete) {
                    crash_points.push(Some(CrashPoint::AfterMovedAside(k)));
                }
                crash_points.push(Some(CrashPoint::AfterOp(k)));
            }

            for cp in crash_points {
                let mut actions = vec![UserAction::None];
                if cp.is_some() {
                    for j in 0..n {
                        actions.push(UserAction::PostCrashWrite(j));
                    }
                } else {
                    for (j, &kind_j) in kinds.iter().enumerate() {
                        if matches!(kind_j, OpKind::Add | OpKind::Modify) {
                            actions.push(UserAction::BeforePlaceCreate(j));
                        }
                    }
                }

                for action in actions {
                    combo_id += 1;
                    let root = test_dir(&format!("w42-r-{combo_id}"));
                    let data = test_dir(&format!("w42-d-{combo_id}"));
                    let src_dir = test_dir(&format!("w42-s-{combo_id}"));

                    // Unrelated file that must never change.
                    write_file(&root, "untouched.txt", b"stay-put");

                    let mut changes = Vec::with_capacity(n);
                    let mut new_dirs = BTreeSet::new();
                    let mut old_hashes: Vec<Option<String>> = Vec::with_capacity(n);
                    let mut new_hashes: Vec<Option<String>> = Vec::with_capacity(n);
                    let mut paths: Vec<String> = Vec::with_capacity(n);

                    for (k, &kind) in kinds.iter().enumerate() {
                        let in_new_dir = kind == OpKind::Add && (k + kc) % 2 == 0;
                        let rel = if in_new_dir {
                            let d = format!("nd{k}");
                            new_dirs.insert(d.clone());
                            format!("{d}/f{k}.bin")
                        } else {
                            format!("f{k}.bin")
                        };
                        paths.push(rel.clone());

                        match kind {
                            OpKind::Add => {
                                let nb = next_bytes(17 + k);
                                let (sp, nh) = write_src(&src_dir, &format!("src_{k}"), &nb);
                                old_hashes.push(None);
                                new_hashes.push(Some(nh.clone()));
                                changes.push(mk_add(&rel, sp, nh));
                            }
                            OpKind::Modify => {
                                let ob = next_bytes(19 + k);
                                let oh = write_file(&root, &rel, &ob);
                                let nb = next_bytes(23 + k);
                                let (sp, nh) = write_src(&src_dir, &format!("src_{k}"), &nb);
                                old_hashes.push(Some(oh.clone()));
                                new_hashes.push(Some(nh.clone()));
                                changes.push(mk_modify(&rel, oh, sp, nh));
                            }
                            OpKind::Delete => {
                                let ob = next_bytes(29 + k);
                                let oh = write_file(&root, &rel, &ob);
                                old_hashes.push(Some(oh.clone()));
                                new_hashes.push(None);
                                changes.push(mk_delete(&rel, oh));
                            }
                            OpKind::Chmod => unreachable!(),
                        }
                    }

                    let mut req = mk_req(&format!("wb_{combo_id}"), &root, changes);
                    req.new_dirs = new_dirs.clone();

                    let mut hooks = TestHooks { crash: cp, ..Default::default() };
                    let mut user_edited: Option<(usize, Vec<u8>)> = None;

                    if let UserAction::BeforePlaceCreate(j) = action {
                        let payload = format!("user-{j}").into_bytes();
                        let payload_c = payload.clone();
                        user_edited = Some((j, payload));
                        hooks.before_place = Some(Arc::new(move |k, t| {
                            if k == j {
                                if let Some(parent) = t.parent() {
                                    let _ = fs::create_dir_all(parent);
                                }
                                fs::write(t, &payload_c).unwrap();
                            }
                        }));
                    }

                    let apply_res = writer(hooks).apply(&data, &req);
                    if cp.is_some() {
                        assert!(matches!(apply_res, Err(WritebackError::InjectedCrash(_))), "combo {combo_id}: expected crash");
                    } else {
                        assert!(apply_res.is_ok(), "combo {combo_id}: unexpected err {apply_res:?}");
                    }

                    let mut moved_aside_user_edit = false;
                    if let UserAction::PostCrashWrite(j) = action {
                        let payload = format!("user-{j}").into_bytes();
                        let target = root.join(&paths[j]);
                        if let Some(parent) = target.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if cp == Some(CrashPoint::AfterMovedAside(j)) {
                            moved_aside_user_edit = true;
                        }
                        fs::write(&target, &payload).unwrap();
                        user_edited = Some((j, payload));
                    }

                    let recs = plain_writer().recover(&data).unwrap();

                    // Check invariants.
                    assert_no_tmp(&root);
                    assert_eq!(fs::read(root.join("untouched.txt")).unwrap(), b"stay-put", "combo {combo_id}: unrelated file changed");

                    let j = journal::read(&data.join(format!("wb_{combo_id}"))).unwrap();
                    assert!(
                        matches!(j.state, JournalState::Applied | JournalState::RolledBack | JournalState::Recovered),
                        "combo {combo_id}: journal not in final state: {:?}",
                        j.state
                    );

                    let mut saw_new = false;
                    let mut saw_old = false;

                    for k in 0..n {
                        let target = root.join(&paths[k]);
                        if let Some((uj, ref ubytes)) = user_edited
                            && k == uj
                        {
                            if moved_aside_user_edit {
                                let in_target = fs::read(&target).ok().as_deref() == Some(ubytes.as_slice());
                                let in_rescued = recs.iter().flat_map(|r| r.rescued.iter()).any(|rel| {
                                    fs::read(data.join(format!("wb_{combo_id}")).join(rel)).ok().as_deref() == Some(ubytes.as_slice())
                                });
                                assert!(in_target || in_rescued, "combo {combo_id}: user edit lost on moved-aside op {uj}");
                            } else {
                                assert_eq!(
                                    fs::read(&target).ok().as_deref(),
                                    Some(ubytes.as_slice()),
                                    "combo {combo_id}: user edit on op {uj} not preserved"
                                );
                            }
                            continue;
                        }

                        let cur = blob_id_file(&target).unwrap();
                        let is_old = cur == old_hashes[k];
                        let is_new = cur == new_hashes[k];
                        assert!(is_old || is_new, "combo {combo_id} op {k}: neither old nor new: cur={cur:?}");
                        if is_new && !is_old {
                            saw_new = true;
                        }
                        if is_old && !is_new {
                            saw_old = true;
                        }
                    }

                    assert!(!(saw_new && saw_old), "combo {combo_id}: mixed old and new states across ops");
                }
            }
        }
    }

    eprintln!("W42 crash-injection matrix: {combo_id} combinations passed in {:.2?}", started.elapsed());
}

// L5 rule 11: Writer::new() carries no test hooks; non-test builds exclude crash injection entirely.
#[test]
fn crash_injection_is_test_only() {
    let w = Writer::new();
    assert!(w.hooks.crash.is_none());
    assert!(w.hooks.before_move_aside.is_none());
    assert!(w.hooks.before_verify.is_none());
    assert!(w.hooks.before_place.is_none());
    assert!(w.hooks.fail_attempt.is_none());
    assert!(!w.hooks.no_hard_links);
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

    let out = writer(hooks).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec!["b.txt".into()] });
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
