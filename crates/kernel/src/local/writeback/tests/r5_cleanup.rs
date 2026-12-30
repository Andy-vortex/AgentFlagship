//! L5-R5: clean-up of a write-back that never started is finished whatever cut it short. From the
//! review of L5-R4 (`acc_r4.rs`).
use super::*;
use crate::local::journal::{self, JournalState};
use crate::util::test_dir;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
#[cfg(windows)]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The clean-up is cut short because pre/0 is held open. `recover` must be able to finish it later.
#[cfg(windows)]
#[test]
fn r5_cleanup_blocked_by_open_image_is_finished_by_recover() {
    use std::os::windows::fs::OpenOptionsExt;
    let (root, data, src) = (test_dir("r5x-a-r"), test_dir("r5x-a-d"), test_dir("r5x-a-s"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r5x_a", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let before = snapshot(&root);
    let jdir = data.join("r5x_a");
    let held: Arc<Mutex<Option<fs::File>>> = Arc::new(Mutex::new(None));
    let (h2, j2) = (Arc::clone(&held), jdir.clone());
    let hooks = TestHooks {
        fail_sync_dir: Some(Arc::new(move |d: &Path| {
            (d == j2.join("new")).then(|| {
                *h2.lock().unwrap() = Some(fs::OpenOptions::new().read(true).share_mode(3).open(j2.join("pre/0")).unwrap());
                io::Error::other("sync failed")
            })
        })),
        ..Default::default()
    };
    let out = writer(hooks).apply(&data, &req);
    // Still held: this `recover` is cut short as well, and must not lose the mark either.
    let r0 = plain_writer().recover(&data);
    held.lock().unwrap().take();
    let r1 = plain_writer().recover(&data);
    let r2 = plain_writer().recover(&data);
    assert_eq!(snapshot(&root), before);
    assert!(matches!(out, Err(WritebackError::Unfinished { .. })), "{out:?}");
    assert!(r0.is_err(), "{r0:?}");
    assert!(r1.is_ok() && r2.is_ok(), "recover is stuck on a discarded directory: {r1:?} {r2:?}");
    assert!(!jdir.exists());
}

/// Power loss at any point of the clean-up: the mark goes last, so what is left is the mark with any
/// part of the rest, then an empty directory.
#[test]
fn r5_cleanup_cut_at_any_point_is_finished_by_recover() {
    for gone in 0..16u8 {
        let data = test_dir(&format!("r5x-b-{gone}"));
        let j = data.join("x");
        fs::create_dir_all(j.join("pre")).unwrap();
        fs::create_dir_all(j.join("new")).unwrap();
        fs::write(j.join("pre/0"), b"old").unwrap();
        fs::write(j.join("new/0"), b"new").unwrap();
        fs::write(j.join("journal.discarded"), b"{}").unwrap();
        for (bit, rel) in ["pre/0", "new/0"].iter().enumerate() {
            if gone & (1 << bit) != 0 {
                fs::remove_file(j.join(rel)).unwrap();
            }
            if gone & (4 << bit) != 0 {
                fs::remove_dir_all(j.join(rel).parent().unwrap()).unwrap();
            }
        }
        let r = plain_writer().recover(&data);
        assert!(r.is_ok() && !j.exists(), "{gone:04b}: {r:?}");
    }
    let data = test_dir("r5x-b-empty");
    fs::create_dir(data.join("x")).unwrap();
    assert!(plain_writer().recover(&data).is_ok() && !data.join("x").exists());
}

/// Whatever cannot be deleted, the mark is still there afterwards and the next `recover` finishes.
#[cfg(unix)]
#[test]
fn r5_the_mark_outlives_what_cannot_be_deleted() {
    use std::os::unix::fs::PermissionsExt;
    for locked in ["pre", "new"] {
        let data = test_dir(&format!("r5x-u-{locked}"));
        let j = data.join("x");
        for dir in ["pre", "new"] {
            fs::create_dir_all(j.join(dir)).unwrap();
            fs::write(j.join(dir).join("0"), b"image").unwrap();
        }
        fs::write(j.join("journal.discarded"), b"{}").unwrap();
        fs::set_permissions(j.join(locked), fs::Permissions::from_mode(0o500)).unwrap();
        let first = plain_writer().recover(&data);
        let marked = j.join("journal.discarded").exists();
        fs::set_permissions(j.join(locked), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(first.is_err() && marked, "{locked}: {first:?}");
        let second = plain_writer().recover(&data);
        assert!(second.is_ok() && !j.exists(), "{locked}: {second:?}");
    }
}

/// Crash inside the very first journal write: a journal temp file (legacy `journal.json.tmp` or
/// unique `journal.json.<pid>-<seq>-<12-hex>.tmp`) exists, `journal.json` never did.
#[test]
fn r5_crash_inside_first_journal_write_is_not_stuck_forever() {
    let data = test_dir("r5x-c");
    fs::create_dir_all(data.join("x")).unwrap();
    fs::write(data.join("x/journal.json.tmp"), b"{\"vers").unwrap();
    fs::create_dir_all(data.join("x2")).unwrap();
    fs::write(data.join("x2/journal.json.4242-0-0123456789ab.tmp"), b"{\"vers").unwrap();
    let r = plain_writer().recover(&data);
    assert!(r.is_ok(), "{r:?}");
    assert!(!data.join("x").exists());
    assert!(!data.join("x2").exists());
    // Anything beside it may be the user's: stays, and is reported.
    fs::create_dir_all(data.join("y/pre")).unwrap();
    fs::write(data.join("y/journal.json.tmp"), b"{\"vers").unwrap();
    fs::write(data.join("y/pre/0"), b"old").unwrap();
    assert!(plain_writer().recover(&data).is_err());
    assert_eq!(fs::read(data.join("y/pre/0")).unwrap(), b"old");
    // Unrecognised `.tmp` file is not deleted.
    let data2 = test_dir("r5x-c2");
    fs::create_dir_all(data2.join("z")).unwrap();
    fs::write(data2.join("z/journal.json.unknown.tmp"), b"keep").unwrap();
    assert!(plain_writer().recover(&data2).is_err());
    assert_eq!(fs::read(data2.join("z/journal.json.unknown.tmp")).unwrap(), b"keep");
}

/// Prepared reached the disk but the write reported an error.
#[test]
fn r5_prepared_on_disk_but_write_reported_an_error() {
    for cleanup_fails in [false, true] {
        let (root, data, src) = (test_dir("r5x-d-r"), test_dir("r5x-d-d"), test_dir("r5x-d-s"));
        let h0 = write_file(&root, "a.txt", b"old0");
        let (s0, n0) = write_src(&src, "s0", b"new0");
        let req = mk_req("r5x_d", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
        let jdir = data.join("r5x_d");
        let j2 = jdir.clone();
        let hooks = TestHooks {
            fail_journal_write: Some(Arc::new(move |j: &journal::Journal| {
                (j.state == JournalState::Prepared).then(|| {
                    journal::write(&j2, j).unwrap();
                    io::Error::other("dir sync failed after rename")
                })
            })),
            fail_cleanup_stage: cleanup_fails.then(|| Arc::new(|_: &Path| Some(io::Error::other("cleanup failed"))) as PathErrHook),
            ..Default::default()
        };
        let out = writer(hooks).apply(&data, &req);
        assert!(plain_writer().recover(&data).is_ok());
        let a = String::from_utf8(fs::read(root.join("a.txt")).unwrap()).unwrap();
        if cleanup_fails {
            assert!(matches!(out, Err(WritebackError::Unfinished { .. })));
            assert_eq!(a, "new0", "a Prepared journal is carried through by recover");
        } else {
            assert!(matches!(out, Err(WritebackError::Io { .. })) && !jdir.exists());
            assert_eq!(a, "old0");
        }
        assert_no_tmp(&root);
    }
}

/// A link inside a discarded directory is removed, never followed.
#[test]
fn r5_recover_does_not_follow_links_inside_a_discarded_dir() {
    let (data, out) = (test_dir("r5x-e-d"), test_dir("r5x-e-o"));
    write_file(&out, "0", b"victim");
    fs::create_dir_all(data.join("x")).unwrap();
    fs::write(data.join("x/journal.discarded"), b"{}").unwrap();
    make_dir_link(&data.join("x/pre"), &out);
    let r = plain_writer().recover(&data);
    assert!(r.is_ok() && !data.join("x").exists(), "{r:?}");
    assert_eq!(fs::read(out.join("0")).unwrap(), b"victim");
    // same without the mark: must stay
    fs::create_dir_all(data.join("y")).unwrap();
    make_dir_link(&data.join("y/pre"), &out);
    assert!(plain_writer().recover(&data).is_err());
    assert_eq!(fs::read(out.join("0")).unwrap(), b"victim");
    let _ = fs::remove_dir(data.join("y/pre"));
}

/// Two applies with one id (needs the caller to break the project lock): the loser's clean-up must
/// not throw away the directory of the one that already moved the user's file.
#[test]
fn r5_same_id_loser_does_not_discard_the_winners_images() {
    let (root, data, src) = (test_dir("r5x-f-r"), test_dir("r5x-f-d"), test_dir("r5x-f-s"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let big = vec![7u8; 96 * 1024 * 1024];
    let (sb, nb) = write_src(&src, "big", &big);
    let win = mk_req("r5x_f", &root, vec![mk_modify("a.txt", h0.clone(), s0, n0)]);
    let lose = mk_req("r5x_f", &root, vec![mk_modify("a.txt", h0, sb, nb)]);
    let done = Arc::new(AtomicBool::new(false));
    let (d1, d2) = (Arc::clone(&done), Arc::clone(&done));
    let data2 = data.to_path_buf();
    let t = std::thread::spawn(move || {
        let r = format!("{:?}", plain_writer().apply(&data2, &lose));
        d1.store(true, Ordering::SeqCst);
        r
    });
    std::thread::sleep(Duration::from_millis(150)); // the loser is hashing its big source, id already checked
    let hooks = TestHooks {
        before_verify: Some(Arc::new(move |_, _: &Path| {
            let t0 = std::time::Instant::now();
            while !d2.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(120) {
                std::thread::sleep(Duration::from_millis(20));
            }
        })),
        ..Default::default()
    };
    let w = writer(hooks).apply(&data, &win);
    let l = t.join().unwrap();
    let mut old_somewhere = false;
    for d in [root.to_path_buf(), data.to_path_buf()] {
        old_somewhere |= snapshot(&d).values().any(|v| v == b"old0");
    }
    assert!(old_somewhere, "the user's old content has no copy left: {w:?} / {l}");
    assert!(matches!(w, Ok(Outcome::Applied { .. })), "{w:?}");
    assert!(l.contains("journal id already exists"), "{l}");
}

/// The directory of a journal is made by one call alone: one that appears after the check of the id
/// is refused and left as it is.
#[test]
fn r5_a_journal_directory_that_is_not_ours_is_refused_and_kept() {
    let (root, data, src) = (test_dir("r5x-g-r"), test_dir("r5x-g-d"), test_dir("r5x-g-s"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r5x_g", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    // A link that leads nowhere: `exists` says no, the name is taken.
    make_dir_link(&data.join("r5x_g"), &data.join("gone"));
    let out = plain_writer().apply(&data, &req);
    assert!(
        matches!(&out, Ok(Outcome::Refused(r)) if matches!(&r[0].reason, RefusalReason::BadRequest(m) if m == "journal id already exists")),
        "{out:?}"
    );
    assert!(fs::symlink_metadata(data.join("r5x_g")).is_ok());
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0");
}

/// A refusal whose clean-up fails keeps its reason in `cause`.
#[test]
fn r5_a_refusal_with_a_failed_cleanup_says_why() {
    let (root, data, src) = (test_dir("r5x-h-r"), test_dir("r5x-h-d"), test_dir("r5x-h-s"));
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r5x_h", &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let hooks = TestHooks {
        no_hard_links_for: Some(Arc::new(|_: &str| true)),
        rename: TestRename::Unsupported,
        fail_cleanup_stage: Some(Arc::new(|_: &Path| Some(io::Error::other("cleanup failed")))),
        ..Default::default()
    };
    match writer(hooks).apply(&data, &req) {
        Err(WritebackError::Unfinished { cause: Some(cause), .. }) => {
            assert!(cause.contains(HARD_LINKS_UNSUPPORTED_MSG) && cause.contains("cleanup failed"), "{cause}");
        }
        other => panic!("{other:?}"),
    }
}

/// `<replaced_dir>/<id>` that appears after the check of the id is not ours either: refused when it
/// is needed, and left alone by every clean-up.
#[test]
fn r5_a_replaced_directory_that_is_not_ours_is_kept() {
    for (case, conflict) in [("i", false), ("j", true)] {
        let id = format!("r5x_{case}");
        let (root, data) = (test_dir(&format!("r5x-{case}-r")), test_dir(&format!("r5x-{case}-d")));
        let (src, rep) = (test_dir(&format!("r5x-{case}-s")), test_dir(&format!("r5x-{case}-p")));
        write_file(&root, "a.txt", if conflict { b"changed since" } else { b"old0" });
        let (s0, n0) = write_src(&src, "s0", b"new0");
        let mut req = mk_req(&id, &root, vec![mk_modify("a.txt", blob_id_bytes(b"old0"), s0, n0)]);
        req.changes[0].keep_replaced = true;
        req.replaced_dir = Some(rep.to_path_buf());
        // Made by "another run" during the hard-link probe, after the check of the id.
        let theirs = rep.join(&id);
        let made = theirs.clone();
        let hooks = TestHooks {
            no_hard_links_for: Some(Arc::new(move |_: &str| {
                fs::create_dir_all(&made).unwrap();
                fs::write(made.join("a.txt"), b"theirs").unwrap();
                false
            })),
            ..Default::default()
        };
        let before = snapshot(&root);
        let out = writer(hooks).apply(&data, &req);
        if conflict {
            assert!(matches!(out, Ok(Outcome::Conflicts(_))), "{out:?}");
        } else {
            let said = matches!(&out, Ok(Outcome::Refused(r)) if matches!(&r[0].reason, RefusalReason::BadRequest(m) if m == "replaced id already exists"));
            assert!(said, "{out:?}");
        }
        assert_eq!(fs::read(theirs.join("a.txt")).unwrap(), b"theirs", "{case}: touched what is not ours");
        assert!(!data.join(&id).exists());
        assert_eq!(snapshot(&root), before);
    }
}

/// Both directories are for the user's eyes only, as everything in the data folder.
#[cfg(unix)]
#[test]
fn r5_own_directories_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_dir("r5x-k");
    let own = dir.join("a/b");
    create_own_dir(&own).unwrap();
    assert_eq!(fs::metadata(&own).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(create_own_dir(&own).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
}
