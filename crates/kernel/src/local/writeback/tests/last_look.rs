//! The last look on its own: whatever the steps before it did or failed to notice, the journal is closed only
//! if what is on the disk allows it, and a file that keeps it open is named.

use super::super::look::Run;
use super::*;
use crate::local::journal::{self, Direction, JournalState, Mark, OpStatus, Phase};
use crate::util::test_dir;

/// What is on the disk when it looks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum There {
    Old,
    New,
    Users,
    Nothing,
    /// The folder of the file is not there.
    NoFolder,
    /// A link to the folder is in its place, and the file from before in the folder.
    Link,
}

#[test]
fn only_what_is_on_the_disk_closes_a_journal() {
    let (old, new): (&[u8], &[u8]) = (b"old", b"new");
    for there in [There::Old, There::New, There::Users, There::Nothing, There::NoFolder, There::Link] {
        for (status, phase) in [
            (OpStatus::Pending, Phase::M0),
            (OpStatus::Pending, Phase::M5),
            (OpStatus::Done, Phase::M4),
            (OpStatus::RolledBack, Phase::M4),
            (OpStatus::Kept, Phase::M4),
        ] {
            for (mark, state) in [
                (None, JournalState::RollingBack),
                (Some(Mark::FromBackup), JournalState::RollingBack),
                (Some(Mark::Lost), JournalState::RollingBack),
                (None, JournalState::Prepared),
            ] {
                let label = format!("{there:?} {status:?} {phase:?} {mark:?} {state:?}");
                let (base, data, src) = (test_dir("look-b"), test_dir("look-d"), test_dir("look-s"));
                let (root, sub) = (base.join("root"), base.join("root").join("sub"));
                let (s, n) = write_src(&src, "a", new);
                let change = mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", old), s, n);
                plain_writer().apply(&data, &mk_req("look", &root, vec![change])).unwrap();
                let jdir = data.join("look");
                let mut journal = journal::read(&jdir).unwrap();
                journal.state = state;
                let op = &mut journal.ops[0];
                (op.status, op.phase, op.mark) = (status, phase, mark);
                op.dir = if state == JournalState::Prepared { Direction::Forward } else { Direction::Restore };

                let file = sub.join("a.txt");
                match there {
                    There::Old | There::Link => fs::write(&file, old).unwrap(),
                    There::New => {}
                    There::Users => fs::write(&file, b"users").unwrap(),
                    There::Nothing => fs::remove_file(&file).unwrap(),
                    There::NoFolder => fs::remove_dir_all(&sub).unwrap(),
                }
                if there == There::Link {
                    fs::rename(&sub, base.join("away")).unwrap();
                    make_dir_link(&sub, &base.join("away"));
                }
                let before = snapshot(&base);
                let real_root = crate::orchestrator::git_run::realpath(&root).unwrap();
                let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
                let told = plain_writer().conclude(&mut ctx, &mut Run::default(), false, "restored").unwrap();

                let touched = phase != Phase::M0;
                let settled = matches!(status, OpStatus::RolledBack | OpStatus::Kept);
                let closes = match there {
                    // To be carried through: the new content, or the user's own.
                    There::New | There::Users if state == JournalState::Prepared => true,
                    _ if state == JournalState::Prepared => false,
                    There::Old | There::Users => true,
                    There::New | There::Nothing => !touched || mark == Some(Mark::Lost),
                    There::NoFolder | There::Link => !touched || settled,
                };
                assert_eq!(told.not_restored.is_empty(), closes, "{label}: {told:?}");
                assert_eq!(journal::read(&jdir).unwrap().is_open(), !closes, "{label}");
                assert!(closes || told.not_restored == ["sub/a.txt"] && !told.forward, "{label}: {told:?}");
                assert_eq!(snapshot(&base), before, "{label}: a look changed something");
            }
        }
    }
}

// One file is dealt with already, and the journal is open for another reason. Its folder may go now: nothing
// of the write-back is in it any more. With the member's content still in it, it is waited for.
#[test]
fn a_file_that_is_dealt_with_does_not_wait_for_its_folder() {
    for (status, waits) in [(OpStatus::RolledBack, false), (OpStatus::Kept, false), (OpStatus::Done, true)] {
        let (base, data, src) = (test_dir("look-b"), test_dir("look-d"), test_dir("look-s"));
        let root = base.join("root");
        let (s, n) = write_src(&src, "a", b"new");
        let change = mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", b"old"), s, n);
        plain_writer().apply(&data, &mk_req("look", &root, vec![change])).unwrap();
        let jdir = data.join("look");
        let mut journal = journal::read(&jdir).unwrap();
        journal.state = JournalState::RollingBack;
        journal.ops[0].status = status;
        journal::write(&jdir, &journal).unwrap();
        fs::rename(root.join("sub"), base.join("away")).unwrap();
        let told = plain_writer().recover(&data).unwrap().remove(0);
        assert_eq!(!told.not_restored.is_empty(), waits, "{status:?}: {told:?}");
        assert_eq!(journal::read(&jdir).unwrap().is_open(), waits, "{status:?}");
    }
}

// The stick is pulled out when the recovery is about to look which way to go. The file whose turn had not
// come yet has not been deleted by anybody: with the stick back, the write-back goes on.
#[test]
fn a_file_before_its_turn_is_not_deleted_with_the_stick_out() {
    let (base, data, src) = (test_dir("look-b"), test_dir("look-d"), test_dir("look-s"));
    let (root, away) = (base.join("root"), base.join("away"));
    let (s, n) = write_src(&src, "a", b"new");
    let changes = ["a.txt", "b.txt"].map(|rel| mk_modify(rel, write_file(&root, rel, b"old"), s.clone(), n.clone()));
    let req = mk_req("look", &root, changes.into());
    writer(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() }).apply(&data, &req).unwrap_err();
    let (from, to) = (root.clone(), away.clone());
    let pull: PathHook = std::sync::Arc::new(move |k, _| {
        if k == 0 {
            fs::rename(&from, &to).unwrap();
        }
    });
    let hooks = TestHooks { before_look: Some(pull), ..Default::default() };
    let (_, told) = writer(hooks).recover_each(&data, |_| true).unwrap().remove(0);
    assert!(matches!(told, Err(WritebackError::Elsewhere(_))), "{told:?}");
    assert_eq!(journal::read(&data.join("look")).unwrap().state, JournalState::Prepared);
    fs::rename(&away, &root).unwrap();
    assert!(plain_writer().recover(&data).unwrap().remove(0).forward);
    assert!(["a.txt", "b.txt"].iter().all(|rel| fs::read(root.join(rel)).unwrap() == b"new"));
}

// Something of ours is still beside a file that is as it should be. Whoever left it there did not say so.
#[test]
fn what_is_left_beside_a_file_keeps_the_journal_open() {
    for there in [There::Old, There::New, There::Users] {
        for state in [JournalState::RollingBack, JournalState::Prepared] {
            for name in 0..3 {
                for status in [OpStatus::Pending, OpStatus::Done, OpStatus::RolledBack, OpStatus::Kept] {
                    let label = format!("{there:?} {state:?} {name} {status:?}");
                    let (base, data, src) = (test_dir("look-b"), test_dir("look-d"), test_dir("look-s"));
                    let root = base.join("root");
                    let (s, n) = write_src(&src, "a", b"new");
                    let change = mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", b"old"), s, n);
                    plain_writer().apply(&data, &mk_req("look", &root, vec![change])).unwrap();
                    let jdir = data.join("look");
                    let mut journal = journal::read(&jdir).unwrap();
                    journal.state = state;
                    let op = &mut journal.ops[0];
                    op.status = status;
                    let file = root.join("sub/a.txt");
                    let bytes: &[u8] = match there {
                        There::Old => b"old",
                        There::Users => b"users",
                        _ => b"new",
                    };
                    fs::write(&file, bytes).unwrap();
                    let beside = file.with_file_name([&op.old, &op.tmp, &op.rtmp][name]);
                    fs::write(&beside, b"something").unwrap();
                    let real_root = crate::orchestrator::git_run::realpath(&root).unwrap();
                    let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
                    let told = plain_writer().conclude(&mut ctx, &mut Run::default(), false, "restored").unwrap();
                    assert_eq!(told.not_restored, ["sub/a.txt"], "{label}");
                    assert!(!told.forward && journal::read(&jdir).unwrap().is_open(), "{label}: closed");
                    // The user has taken care of it: then nothing keeps it open.
                    fs::remove_file(&beside).unwrap();
                    let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
                    let told = plain_writer().conclude(&mut ctx, &mut Run::default(), false, "restored").unwrap();
                    let closes = if state == JournalState::Prepared { there != There::Old } else { there != There::New };
                    assert_eq!(told.not_restored.is_empty(), closes, "{label}: {told:?}");
                }
            }
        }
    }
}

// Nobody knows whose content a file has that cannot be read. Only in the very process that wrote the journal it is
// known that the write-back had not come to it.
#[test]
fn a_file_that_cannot_be_read_keeps_the_journal_open() {
    for state in [JournalState::RollingBack, JournalState::Prepared] {
        for (status, phase) in [
            (OpStatus::Pending, Phase::M0),
            (OpStatus::Pending, Phase::M3),
            (OpStatus::Done, Phase::M4),
            (OpStatus::RolledBack, Phase::M4),
            (OpStatus::Kept, Phase::M4),
        ] {
            for mark in [None, Some(Mark::FromBackup), Some(Mark::Lost)] {
                for live in [false, true] {
                    let label = format!("{state:?} {status:?} {phase:?} {mark:?} live {live}");
                    let (base, data, src) = (test_dir("look-b"), test_dir("look-d"), test_dir("look-s"));
                    let root = base.join("root");
                    let (s, n) = write_src(&src, "a", b"new");
                    let change = mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", b"old"), s, n);
                    plain_writer().apply(&data, &mk_req("look", &root, vec![change])).unwrap();
                    let jdir = data.join("look");
                    let mut journal = journal::read(&jdir).unwrap();
                    journal.state = state;
                    let op = &mut journal.ops[0];
                    (op.status, op.phase, op.mark) = (status, phase, mark);
                    let held = crate::util::Unreadable::new(&root.join("sub/a.txt"));
                    let real_root = crate::orchestrator::git_run::realpath(&root).unwrap();
                    let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
                    let told = plain_writer().conclude(&mut ctx, &mut Run::default(), live, "restored").unwrap();
                    drop(held);
                    let closes = live && state == JournalState::RollingBack && phase == Phase::M0;
                    assert_eq!(told.not_restored.is_empty(), closes, "{label}: {told:?}");
                    assert_eq!(journal::read(&jdir).unwrap().is_open(), !closes, "{label}");
                }
            }
        }
    }
}

// A link may take the place of the folder right before the temporary file is made. `create_new` follows it on Unix;
// some versions of Windows refuse by themselves.
#[test]
fn no_temporary_file_is_made_behind_a_link() {
    let (base, data, src) = (test_dir("stage-b"), test_dir("stage-d"), test_dir("stage-s"));
    let (root, sub, away) = (base.join("root"), base.join("root").join("sub"), base.join("away"));
    let (s, n) = write_src(&src, "a", b"new");
    let change = mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", b"old"), s, n.clone());
    writer(TestHooks { crash: Some(CrashPoint::AfterStaged(0)), ..Default::default() })
        .apply(&data, &mk_req("stage", &root, vec![change]))
        .unwrap_err();
    let jdir = data.join("stage");
    let mut journal = journal::read(&jdir).unwrap();
    let staged = sub.join(&journal.ops[0].rtmp);
    let image = journal.ops[0].post.clone().unwrap();
    let real_root = crate::orchestrator::git_run::realpath(&root).unwrap();
    for linked in [true, false] {
        if linked {
            fs::rename(&sub, &away).unwrap();
            make_dir_link(&sub, &away);
        }
        let before = snapshot(&base);
        let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
        let made = plain_writer().stage_image(&mut ctx, 0, &image, &staged, None, MODE_FILE, Some(&n));
        if linked {
            let why = format!("{:?}", made.unwrap_err());
            assert!(why.contains("not the one it was"), "{why}");
            assert_eq!(snapshot(&base), before, "something was made behind the link");
            fs::remove_dir(&sub).or_else(|_| fs::remove_file(&sub)).unwrap();
            fs::rename(&away, &sub).unwrap();
        } else {
            made.unwrap();
            assert_eq!(fs::read(&staged).unwrap(), b"new");
        }
    }
}

// L6b #5 (mutation 117): during live rollback of a Modify op at Phase::M1, whether the target was moved aside
// is decided by whether `old` exists on disk (`has_old`).
// - When `old` does NOT exist and target became unreadable right before move_aside, rollback resets M1 -> M0 and
//   closes the journal cleanly as `Outcome::Busy` (not `WritebackError::Unfinished`).
// - When `old` DOES exist (moved aside before M2 could be written) and target is recreated unreadable, rollback
//   must NOT reset M1 -> M0 or close the journal with an unreadable target.
#[test]
fn live_rollback_at_m1_checks_old_file_on_disk_when_target_unreadable() {
    // Part A: `old` is NOT on disk -> target became unreadable before move_aside -> journal closes cleanly as Busy.
    {
        let (base, data, src) = (test_dir("m117-no-old-b"), test_dir("m117-no-old-d"), test_dir("m117-no-old-s"));
        let root = base.join("root");
        let (s, n) = write_src(&src, "a", b"new");
        let change = mk_modify("a.txt", write_file(&root, "a.txt", b"old"), s, n);
        let lock: std::sync::Arc<std::sync::Mutex<Option<crate::util::Unreadable>>> = Default::default();
        let lock_hook = lock.clone();
        let hooks = TestHooks {
            before_move_aside: Some(std::sync::Arc::new(move |k, target| {
                if k == 0 {
                    *lock_hook.lock().unwrap() = Some(crate::util::Unreadable::new(target));
                }
            })),
            ..Default::default()
        };
        let res = writer(hooks).apply(&data, &mk_req("m117a", &root, vec![change]));
        drop(lock.lock().unwrap().take());
        match res {
            Ok(Outcome::Busy { busy, not_restored }) => {
                assert_eq!(busy, vec!["a.txt"]);
                assert!(not_restored.is_empty(), "not_restored should be empty: {not_restored:?}");
            }
            other => panic!("expected clean Outcome::Busy when target was never moved aside, got {other:?}"),
        }
        assert!(!journal::read(&data.join("m117a")).unwrap().is_open(), "journal must be closed");
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old");
    }

    // Part B: `old` IS on disk (moved aside before M2 was recorded) and target is unreadable -> journal MUST stay open.
    {
        let (base, data, src) = (test_dir("m117-has-old-b"), test_dir("m117-has-old-d"), test_dir("m117-has-old-s"));
        let root = base.join("root");
        let (s, n) = write_src(&src, "a", b"new");
        let change = mk_modify("a.txt", write_file(&root, "a.txt", b"old"), s, n);
        // Stop right after move_aside: `old` is on disk and journal still records `Phase::M1`.
        writer(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() })
            .apply(&data, &mk_req("m117b", &root, vec![change]))
            .unwrap_err();
        let jdir = data.join("m117b");
        let mut journal = journal::read(&jdir).unwrap();
        assert_eq!(journal.ops[0].phase, Phase::M1);
        assert!(root.join(&journal.ops[0].old).exists(), "old must exist on disk");
        let target_path = root.join("a.txt");
        fs::write(&target_path, b"user-new").unwrap();
        let lock = crate::util::Unreadable::new(&target_path);
        let real_root = crate::orchestrator::git_run::realpath(&root).unwrap();
        let mut ctx = JournalCtx { jdir: &jdir, real_root: &real_root, journal: &mut journal };
        let mut not_restored = Vec::new();
        plain_writer().rollback(&mut ctx, "busy", None, &mut not_restored).unwrap();
        drop(lock);
        assert!(not_restored.contains(&"a.txt".to_string()), "expected a.txt in not_restored: {not_restored:?}");
        assert!(journal::read(&jdir).unwrap().is_open(), "journal must remain open");
        assert_eq!(journal::read(&jdir).unwrap().ops[0].phase, Phase::M1, "must not reset M1 to M0 when old exists");
    }
}
