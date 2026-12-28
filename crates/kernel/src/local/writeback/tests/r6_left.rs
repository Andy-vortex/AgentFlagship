//! What a recovery leaves for the next look, and what it must not take for the user's doing.

use super::*;
use crate::local::journal::{self, OpStatus};
use crate::util::test_dir;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Two changed files, `a.txt` and `b.txt`, not written yet.
fn two(id: &str, root: &Path, src: &Path) -> Request {
    let (h0, h1) = (write_file(root, "a.txt", b"old0"), write_file(root, "b.txt", b"old1"));
    let ((s0, nh0), (s1, nh1)) = (write_src(src, "s0", b"new0"), write_src(src, "s1", b"new1"));
    mk_req(id, root, vec![mk_modify("a.txt", h0, s0, nh0), mk_modify("b.txt", h1, s1, nh1)])
}

/// Runs `act` once, right before the file number `at` is touched.
fn once_before(at: usize, act: impl Fn() + Send + Sync + 'static) -> TestHooks {
    let done = AtomicBool::new(false);
    TestHooks {
        before_op: Some(Arc::new(move |k, _| {
            if k == at && !done.swap(true, Ordering::SeqCst) {
                act();
            }
        })),
        ..Default::default()
    }
}

fn texts(root: &Path) -> [Vec<u8>; 2] {
    ["a.txt", "b.txt"].map(|name| fs::read(root.join(name)).unwrap())
}

// Between the look at a file and the write the folder gives way to a link to one just like it.
#[test]
fn no_file_is_written_once_the_folder_has_gone() {
    for cut in [false, true] {
        let base = test_dir("r6-gone");
        let (root, away, other) = (base.join("root"), base.join("away"), base.join("other"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let (data, src) = (test_dir("r6-gone-data"), test_dir("r6-gone-src"));
        let req = two("wb_gone", &root, &src);
        two("unused", &other, &src);
        let not_ours = snapshot(&other);
        let (from, to, there) = (root.clone(), away.clone(), other.clone());
        let hooks = once_before(1, move || {
            fs::rename(&from, &to).unwrap();
            make_dir_link(&from, &there);
        });
        if cut {
            writer(TestHooks { crash: Some(CrashPoint::AfterJournal), ..Default::default() }).apply(&data, &req).unwrap_err();
            writer(hooks).only_at(&root).recover_each(&data, |_| true).unwrap().remove(0).1.unwrap_err();
        } else {
            writer(hooks).only_at(&root).apply(&data, &req).unwrap_err();
        }
        assert_eq!(snapshot(&other), not_ours, "{cut}: another folder was changed");
        assert_eq!(texts(&away), [b"new0".to_vec(), b"old1".to_vec()], "{cut}");
        assert!(journal::read(&data.join("wb_gone")).unwrap().is_open(), "{cut}");
        fs::remove_dir(&root).or_else(|_| fs::remove_file(&root)).unwrap();
        fs::rename(&away, &root).unwrap();
        plain_writer().only_at(&root).recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
        assert_eq!(texts(&root), [b"old0".to_vec(), b"old1".to_vec()], "{cut}");
        assert_no_tmp(&root);
    }
}

// The folder is away for one file only: nobody saw what the user did to that one, so it is not theirs.
#[test]
fn a_file_whose_folder_was_away_for_a_moment_is_not_taken_for_changed() {
    let base = test_dir("r6-moment");
    let (root, away) = (base.join("root"), base.join("away"));
    fs::create_dir(&root).unwrap();
    let (data, src) = (test_dir("r6-moment-data"), test_dir("r6-moment-src"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let ((s0, nh0), (s1, nh1)) = (write_src(&src, "s0", b"new0"), write_src(&src, "s1", b"new1"));
    let req = mk_req("wb_moment", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_add("b.txt", s1, nh1)]);
    writer(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..Default::default() }).apply(&data, &req).unwrap_err();
    let (from, to, home, back) = (root.clone(), away.clone(), root.clone(), away.clone());
    let hooks = TestHooks {
        before_op: Some(Arc::new(move |k, _| {
            if k == 1 {
                fs::rename(&from, &to).unwrap();
            }
        })),
        // In its place again when the next file is looked at.
        before_look: Some(Arc::new(move |k, _| {
            if k == 0 && back.exists() {
                fs::rename(&back, &home).unwrap();
            }
        })),
        ..Default::default()
    };
    writer(hooks).only_at(&root).recover_each(&data, |_| false).unwrap().remove(0).1.unwrap_err();
    if away.exists() {
        fs::rename(&away, &root).unwrap();
    }
    let journal = journal::read(&data.join("wb_moment")).unwrap();
    assert!(journal.is_open() && journal.ops.iter().all(|op| op.status != OpStatus::Kept), "{journal:?}");
    plain_writer().only_at(&root).recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
    assert!(fs::read(root.join("a.txt")).unwrap() == b"old0" && !root.join("b.txt").exists());
    assert_no_tmp(&root);
}

// The user saves right before a recovery puts the old content back: theirs, and on record as theirs.
#[test]
fn a_file_changed_right_before_it_is_put_back_is_on_record_as_kept() {
    let (root, data, src) = (test_dir("r6-kept"), test_dir("r6-kept-data"), test_dir("r6-kept-src"));
    let req = two("wb_kept", &root, &src);
    writer(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..Default::default() }).apply(&data, &req).unwrap_err();
    let users = root.join("b.txt");
    let hooks = once_before(1, move || fs::write(&users, b"the user's").unwrap());
    let done = writer(hooks).recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
    assert_eq!((done.kept_user, done.not_restored), (vec!["b.txt".to_string()], vec![]));
    let journal = journal::read(&data.join("wb_kept")).unwrap();
    assert!(!journal.is_open());
    assert_eq!(journal.ops[1].status, OpStatus::Kept, "nobody will be told of it");
    assert_eq!(texts(&root), [b"old0".to_vec(), b"the user's".to_vec()]);
}

// Another program opens the file right before it is put back: it is not back, and the journal stays open.
#[test]
fn a_file_held_right_before_it_is_put_back_is_named_and_waited_for() {
    let (root, data, src) = (test_dir("r6-held"), test_dir("r6-held-data"), test_dir("r6-held-src"));
    let req = two("wb_held", &root, &src);
    writer(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..Default::default() }).apply(&data, &req).unwrap_err();
    let hooks = TestHooks { fail_attempt: Some(Arc::new(|k, _| (k == 1).then(busy_error))), ..Default::default() };
    let done = writer(hooks).recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
    assert_eq!((done.not_restored, done.forward), (vec!["b.txt".to_string()], false));
    assert!(journal::read(&data.join("wb_held")).unwrap().is_open(), "nobody will put it back");
    assert_eq!(texts(&root), [b"old0".to_vec(), b"new1".to_vec()]);
    plain_writer().recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
    assert_eq!(texts(&root), [b"old0".to_vec(), b"old1".to_vec()]);
}

// Cut off once the file was gone and before the journal had it: that one may be half done, and only that.
#[test]
fn a_deletion_the_journal_does_not_have_yet_counts_as_half_done() {
    let (root, data) = (test_dir("r6-half"), test_dir("r6-half-data"));
    let (h0, h1) = (write_file(&root, "a.txt", b"old0"), write_file(&root, "b.txt", b"old1"));
    let req = mk_req("wb_half", &root, vec![mk_delete("a.txt", h0), mk_delete("b.txt", h1)]);
    writer(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() }).apply(&data, &req).unwrap_err();
    assert!(!root.join("a.txt").exists());
    assert_eq!(half_written(&journal::read(&data.join("wb_half")).unwrap()), ["a.txt"]);
}

// What was set aside is gone when it is looked at: that says nothing of the user's changes, so what is in
// the file's place is not moved away for it.
#[test]
fn a_file_set_aside_that_is_gone_is_not_taken_for_changed() {
    for cut in [false, true] {
        let (root, data, src) = (test_dir("r6-aside"), test_dir("r6-aside-data"), test_dir("r6-aside-src"));
        let req = two("wb_aside", &root, &src);
        let hooks = TestHooks {
            before_verify: Some(Arc::new(|k, old| {
                if k == 1 {
                    fs::remove_file(old).unwrap();
                }
            })),
            ..Default::default()
        };
        let left = if cut {
            writer(TestHooks { crash: Some(CrashPoint::AfterJournal), ..Default::default() }).apply(&data, &req).unwrap_err();
            writer(hooks).recover_each(&data, |_| true).unwrap().remove(0).1.unwrap().not_restored
        } else {
            match writer(hooks).apply(&data, &req) {
                Err(WritebackError::Unfinished { not_restored, .. }) => not_restored,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(left, ["b.txt"], "{cut}");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"new1", "{cut}: taken away");
        let journal = journal::read(&data.join("wb_aside")).unwrap();
        assert!(journal.is_open() && journal.ops.iter().all(|op| op.status != OpStatus::Kept), "{cut}: {journal:?}");
        plain_writer().recover_each(&data, |_| false).unwrap().remove(0).1.unwrap();
        assert_eq!(texts(&root), [b"old0".to_vec(), b"old1".to_vec()], "{cut}");
        assert_no_tmp(&root);
    }
}

// On record and not there, because the power went in between or the user took the empty folder away.
#[test]
fn a_folder_on_record_that_is_not_there_is_made() {
    for deleted in [false, true] {
        for wanted in [true, false] {
            let label = format!("{deleted}-{wanted}");
            let (root, data, src) = (test_dir("r6-dir"), test_dir("r6-dir-data"), test_dir("r6-dir-src"));
            let h0 = write_file(&root, "a.txt", b"old0");
            let ((s0, nh0), (s1, nh1)) = (write_src(&src, "s0", b"new0"), write_src(&src, "s1", b"new1"));
            let mut req = mk_req("wb_dir", &root, vec![mk_modify("a.txt", h0, s0, nh0), mk_add("sub/in/b.txt", s1, nh1)]);
            req.new_dirs = ["sub".to_string(), "sub/in".to_string()].into();
            let point = if deleted { CrashPoint::AfterStaged(1) } else { CrashPoint::AfterDirRecorded };
            writer(TestHooks { crash: Some(point), ..Default::default() }).apply(&data, &req).unwrap_err();
            if deleted {
                fs::remove_dir_all(root.join("sub")).unwrap();
            }
            assert!(!root.join("sub").exists() && !journal::read(&data.join("wb_dir")).unwrap().created_dirs.is_empty(), "{label}");
            let done = plain_writer().recover_each(&data, |_| wanted).unwrap().remove(0).1;
            let done = done.unwrap_or_else(|e| panic!("{label}: {e:?}"));
            assert_eq!((done.forward, done.not_restored), (wanted, vec![]), "{label}");
            if wanted {
                assert_eq!(fs::read(root.join("sub/in/b.txt")).unwrap(), b"new1");
            } else {
                assert!(!root.join("sub").exists() && fs::read(root.join("a.txt")).unwrap() == b"old0");
            }
            assert!(!journal::read(&data.join("wb_dir")).unwrap().is_open(), "{label}");
            assert_no_tmp(&root);
        }
    }
}

// What a file without some of its rights is told as, and that the new content put beside one is gone again.
#[cfg(unix)]
#[test]
fn a_file_without_rights_is_read_only_only_when_it_can_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let set = |path: &Path, mode: u32| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    for mode in [0o000, 0o200, 0o444] {
        let (root, data, src) = (test_dir("r6-mode"), test_dir("r6-mode-data"), test_dir("r6-mode-src"));
        let req = two("wb_mode", &root, &src);
        set(&root.join("b.txt"), mode);
        let writer = plain_writer();
        let told = writer.apply(&data, &req).unwrap();
        assert_eq!(writer.refused(), (mode != 0o444).then_some(13), "{mode:o}: EACCES");
        let expected = if mode == 0o444 {
            Outcome::Conflicts(vec![Conflict { path: "b.txt".into(), reason: ConflictReason::ReadOnly }])
        } else {
            Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec![] }
        };
        assert_eq!(told, expected, "{mode:o}");
        assert!(!data.join("wb_mode").exists(), "{mode:o}: a journal is left");
        set(&root.join("b.txt"), 0o644);
        assert_eq!(texts(&root), [b"old0".to_vec(), b"old1".to_vec()], "{mode:o}");
    }
    for mode in [0o000, 0o200] {
        let (root, data, src) = (test_dir("r6-late"), test_dir("r6-late-data"), test_dir("r6-late-src"));
        let req = two("wb_late", &root, &src);
        let users = root.join("b.txt");
        let hooks = once_before(1, move || fs::set_permissions(&users, fs::Permissions::from_mode(mode)).unwrap());
        let told = writer(hooks).apply(&data, &req).unwrap();
        assert_eq!(told, Outcome::Busy { busy: vec!["b.txt".into()], not_restored: vec![] }, "{mode:o}");
        assert_no_tmp(&root);
        assert!(journal::read(&data.join("wb_late")).map_or(true, |journal| !journal.is_open()), "{mode:o}");
        assert_eq!(fs::metadata(root.join("b.txt")).unwrap().permissions().mode() & 0o777, mode, "the user's rights were changed");
        set(&root.join("b.txt"), 0o644);
        assert_eq!(texts(&root), [b"old0".to_vec(), b"old1".to_vec()], "{mode:o}");
    }
}
