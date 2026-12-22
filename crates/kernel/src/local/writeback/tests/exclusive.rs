//! L5b: writing back on a volume without hard links (exFAT, FAT32, some network shares).
use super::*;
use crate::local::journal::{self, JournalState, OpStatus};
use crate::util::test_dir;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

fn no_links() -> TestHooks {
    Vol::NoLinks.hooks()
}

fn crash_at(point: CrashPoint) -> TestHooks {
    TestHooks { crash: Some(point), ..no_links() }
}

/// A hook that runs `act` the first time it is called for op 0.
fn once(act: impl Fn(&Path) + Send + Sync + 'static) -> PathHook {
    let calls = AtomicU32::new(0);
    Arc::new(move |k, path| {
        if k == 0 && calls.fetch_add(1, Ordering::SeqCst) == 0 {
            act(path);
        }
    })
}

struct Case {
    root: crate::util::TestDir,
    data: crate::util::TestDir,
    _src: crate::util::TestDir,
    req: Request,
}

impl Case {
    /// `a.txt` goes from `old` (nothing: it is added) to `new`.
    fn new(tag: &str, old: Option<&[u8]>, new: &[u8]) -> Case {
        let (root, data, src) = (test_dir(&format!("l5b-{tag}-r")), test_dir(&format!("l5b-{tag}-d")), test_dir(&format!("l5b-{tag}-s")));
        let (s, n) = write_src(&src, "s", new);
        let change = match old {
            Some(old) => mk_modify("a.txt", write_file(&root, "a.txt", old), s, n),
            None => mk_add("a.txt", s, n),
        };
        let req = mk_req(&format!("l5b_{tag}"), &root, vec![change]);
        Case { root, data, _src: src, req }
    }

    fn apply(&self, hooks: TestHooks) -> Result<Outcome, WritebackError> {
        writer(hooks).apply(&self.data, &self.req)
    }

    fn crash(&self, hooks: TestHooks) {
        let out = self.apply(hooks);
        assert!(matches!(out, Err(WritebackError::InjectedCrash(_))), "{out:?}");
    }

    fn recover(&self) -> Recovered {
        let mut all = plain_writer().recover(&self.data).unwrap();
        assert_eq!(all.len(), 1);
        assert!(plain_writer().recover(&self.data).unwrap().is_empty());
        assert_no_tmp(&self.root);
        all.remove(0)
    }

    fn target(&self) -> PathBuf {
        self.root.join("a.txt")
    }

    fn content(&self) -> Option<Vec<u8>> {
        fs::read(self.target()).ok()
    }

    fn journal(&self) -> journal::Journal {
        journal::read(&self.data.join(&self.req.id)).unwrap()
    }

    fn rescued(&self) -> Vec<Vec<u8>> {
        let dir = self.data.join(&self.req.id).join("rescued");
        fs::read_dir(dir).map(|rd| rd.map(|e| fs::read(e.unwrap().path()).unwrap()).collect()).unwrap_or_default()
    }
}

#[test]
fn a_volume_without_hard_links_is_written_and_undone() {
    let (root, data, src) = (test_dir("l5b-all-r"), test_dir("l5b-all-d"), test_dir("l5b-all-s"));
    // More than one piece, not a whole number of them.
    let big: Vec<u8> = (0..200_001u32).map(|i| (i % 251) as u8).collect();
    let hm = write_file(&root, "m.txt", b"old m");
    let hd = write_file(&root, "gone/d.txt", b"old d");
    write_file(&root, "u.txt", b"untouched");
    let (sm, nm) = write_src(&src, "m", &big);
    let (sa, na) = write_src(&src, "a", b"new a");
    let (se, ne) = write_src(&src, "e", b"");
    let changes = vec![mk_modify("m.txt", hm, sm, nm), mk_delete("gone/d.txt", hd), mk_add("new/a.txt", sa, na), mk_add("empty", se, ne)];
    let mut req = mk_req("l5b_all", &root, changes);
    req.new_dirs = ["new".to_string()].into_iter().collect();
    let before = snapshot(&root);

    let out = writer(no_links()).apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
    assert_eq!(fs::read(root.join("m.txt")).unwrap(), big);
    assert_eq!(fs::read(root.join("new/a.txt")).unwrap(), b"new a");
    assert_eq!(fs::read(root.join("empty")).unwrap(), b"");
    assert!(!root.join("gone/d.txt").exists());
    assert_no_tmp(&root);
    let j = journal::read(&data.join("l5b_all")).unwrap();
    assert!(j.ops.iter().all(|op| op.exclusive && op.claim.is_none() && op.status == OpStatus::Done));

    let undo = undo_request(&data.join("l5b_all"), "l5b_all_undo").unwrap();
    let out = writer(no_links()).apply(&data, &undo).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
    assert_eq!(snapshot(&root), before);
}

#[test]
fn only_the_folders_without_hard_links_take_the_other_way() {
    let (root, data, src) = (test_dir("l5b-mix-r"), test_dir("l5b-mix-d"), test_dir("l5b-mix-s"));
    let ha = write_file(&root, "a.txt", b"old a");
    fs::create_dir(root.join("stick")).unwrap();
    let (sa, na) = write_src(&src, "a", b"new a");
    let (sb, nb) = write_src(&src, "b", b"new b");
    let mut req = mk_req("l5b_mix", &root, vec![mk_modify("a.txt", ha, sa, na), mk_add("stick/new/b.txt", sb, nb)]);
    req.new_dirs = ["stick/new".to_string()].into_iter().collect();
    let hooks = TestHooks { no_hard_links_for: Some(Arc::new(|dir| dir == "stick")), ..Default::default() };
    assert!(matches!(writer(hooks).apply(&data, &req).unwrap(), Outcome::Applied(_)));
    let j = journal::read(&data.join("l5b_mix")).unwrap();
    assert_eq!(j.ops.iter().map(|op| op.exclusive).collect::<Vec<_>>(), [false, true]);
    assert_eq!(fs::read(root.join("stick/new/b.txt")).unwrap(), b"new b");
}

#[test]
fn a_file_created_right_before_the_name_is_taken_is_kept() {
    for (tag, old) in [("raceadd", None), ("racemod", Some(b"old".as_slice()))] {
        // Empty too: there is nothing in it to tell it by.
        for user in [b"user".as_slice(), b""] {
            let case = Case::new(&format!("{tag}{}", user.len()), old, b"new content");
            let hooks = TestHooks { before_place: Some(once(move |t| fs::write(t, user).unwrap())), ..no_links() };
            let out = case.apply(hooks).unwrap();
            assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
            assert_eq!(case.content().as_deref(), Some(user), "{tag}");
            assert_eq!(case.journal().state, JournalState::RolledBack);
            assert_no_tmp(&case.root);
        }
    }
}

/// The very last moment: between the look at the target and the create.
#[test]
fn only_an_exclusive_create_brings_a_target_into_being() {
    for user in [b"user".as_slice(), b""] {
        let case = Case::new(&format!("late{}", user.len()), Some(b"old"), b"new content");
        let target = case.target();
        // The claim is written after the look, and before the create.
        let calls = AtomicU32::new(0);
        let hook = move |j: &journal::Journal| {
            if j.ops.iter().any(|op| op.claim.is_some()) && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                fs::write(&target, user).unwrap();
            }
            None
        };
        let out = case.apply(TestHooks { fail_journal_write: Some(Arc::new(hook)), ..no_links() }).unwrap();
        assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
        assert_eq!(case.content().as_deref(), Some(user));
        assert_no_tmp(&case.root);
    }
}

/// The user saved at the last moment, and creates the file again while their version is put back.
#[test]
fn a_file_created_while_the_users_version_is_put_back_is_kept() {
    let case = Case::new("m6", Some(b"old"), b"new content");
    let places = Arc::new(AtomicU32::new(0));
    let hooks = TestHooks {
        before_move_aside: Some(once(|t| fs::write(t, b"first save").unwrap())),
        before_place: Some(Arc::new(move |_, t| {
            if places.fetch_add(1, Ordering::SeqCst) == 1 {
                fs::write(t, b"second save").unwrap();
            }
        })),
        ..no_links()
    };
    assert!(matches!(case.apply(hooks).unwrap(), Outcome::Conflicts(_)));
    assert_eq!(case.content().unwrap(), b"second save");
    assert_eq!(case.rescued(), [b"first save"]);
}

/// Saving over a half-written file: impossible on Windows, theirs everywhere else.
#[test]
fn a_save_into_a_half_written_file_is_never_written_over() {
    let case = Case::new("half", None, b"new content");
    let saved = Arc::new(Mutex::new(false));
    let (calls, s) = (AtomicU32::new(0), Arc::clone(&saved));
    let hook = move |_, t: &Path| {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            assert_eq!(fs::read(t).unwrap(), b"new co");
            *s.lock().unwrap() = fs::write(t, b"user").is_ok();
        }
    };
    let out = case.apply(TestHooks { during_place: Some(Arc::new(hook)), ..no_links() }).unwrap();
    assert_eq!(*saved.lock().unwrap(), cfg!(unix));
    if cfg!(unix) {
        assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
        assert_eq!(case.content().unwrap(), b"user");
    } else {
        assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
        assert_eq!(case.content().unwrap(), b"new content");
    }
}

/// Every place the copy can stop at, for a new and for an existing file.
#[test]
fn a_copy_cut_short_is_finished_by_recover() {
    for (i, old) in [None, Some(b"old".as_slice()), Some(b"")].into_iter().enumerate() {
        for (p, point) in Vol::NoLinks.own_crash_points(0).into_iter().take(3).enumerate() {
            let case = Case::new(&format!("cut{i}{p}"), old, b"new content");
            case.crash(crash_at(point));
            let left = case.content().unwrap();
            assert_eq!(left, [b"".as_slice(), b"new co", b"new content"][p]);
            assert!(case.recover().forward);
            assert_eq!(case.content().unwrap(), b"new content", "{point:?}");
        }
    }
}

/// `recover` itself stops after it moved the unfinished copy away, and the user is faster.
#[test]
fn recover_cut_short_while_it_removes_a_copy_goes_on() {
    for user in [None, Some(b"new co".as_slice())] {
        let case = Case::new(&format!("unclaim{}", user.is_some()), None, b"new content");
        case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
        let cut = writer(TestHooks { crash: Some(CrashPoint::InUnclaim(0)), ..Default::default() }).recover(&case.data);
        assert!(matches!(cut, Err(WritebackError::InjectedCrash(_))), "{cut:?}");
        assert_eq!(case.content(), None);
        if let Some(user) = user {
            fs::write(case.target(), user).unwrap();
        }
        let recovered = case.recover();
        assert_eq!(recovered.forward, user.is_none());
        assert_eq!(case.content().unwrap(), user.unwrap_or(b"new content"));
    }
}

/// Nothing is written before the journal says the file is ours, so content without that is not.
#[test]
fn content_in_a_file_the_journal_does_not_call_ours_is_the_users() {
    let case = Case::new("notmade", None, b"new content");
    case.crash(crash_at(CrashPoint::AfterClaimed(0)));
    assert!(!case.journal().ops[0].claim.as_ref().unwrap().made);
    fs::write(case.target(), b"new co").unwrap();
    assert_eq!(case.recover().kept_user, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"new co");
}

/// After a power cut the user repairs the half file before the app is started again.
#[test]
fn a_file_repaired_after_a_crash_is_kept() {
    let case = Case::new("repaired", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    fs::write(case.target(), b"my content").unwrap();
    assert_eq!(case.recover().kept_user, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"my content");
}

/// What cannot be told from a copy cut short is replaced, but a copy of it is kept.
#[test]
fn an_unfinished_copy_with_content_is_kept_in_rescued() {
    let case = Case::new("rescued", None, b"new content");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    fs::write(case.target(), b"new c").unwrap();
    assert_eq!(case.recover().rescued.len(), 1);
    assert_eq!(case.rescued(), [b"new c"]);
}

/// The length reached the disk and some of the data did not.
#[test]
fn a_copy_with_sectors_never_written_is_recognised() {
    let new: Vec<u8> = (0..3000u32).map(|i| (i % 250) as u8 + 1).collect();
    let case = Case::new("sectors", Some(b"old"), &new);
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    let mut torn = new.clone();
    torn[512..1536].fill(0);
    fs::write(case.target(), &torn).unwrap();
    assert!(case.recover().forward);
    assert_eq!(case.content().unwrap(), new);

    // One byte of somebody else's is enough to leave it alone.
    let case = Case::new("sectors2", Some(b"old"), &new);
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    torn[600] = 7;
    fs::write(case.target(), &torn).unwrap();
    assert_eq!(case.recover().kept_user, ["a.txt"]);
    assert_eq!(case.content().unwrap(), torn);
}

/// The old content is the beginning of the new one, as in every log and list that grows.
#[test]
fn the_old_content_is_not_taken_for_a_copy_cut_short() {
    let case = Case::new("grown", Some(b"line 1\n"), b"line 1\nline 2\n");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    fs::write(case.target(), b"line 1\n").unwrap();
    let recovered = case.recover();
    assert!(recovered.forward && recovered.rescued.is_empty(), "{recovered:?}");
    assert_eq!(case.content().unwrap(), b"line 1\nline 2\n");
}

/// The same while it is being rolled back, with nothing but the target left to lose.
#[test]
fn an_old_file_that_is_back_is_not_taken_away_again() {
    let case = Case::new("grown2", Some(b"line 1\n"), b"line 1\nline 2\n");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    let mut j = case.journal();
    j.state = JournalState::RollingBack;
    journal::write(&case.data.join(&case.req.id), &j).unwrap();
    fs::remove_file(case.root.join(&j.ops[0].old)).unwrap();
    fs::write(case.target(), b"line 1\n").unwrap();
    assert!(case.recover().kept_user.is_empty());
    assert_eq!(case.content().unwrap(), b"line 1\n");
}

/// The disk fails half way: the old file is back, and nothing of the half one is left.
#[test]
fn an_error_half_way_puts_the_old_file_back() {
    for at in 0..5u32 {
        let case = Case::new(&format!("err{at}"), Some(b"old"), b"new content");
        let calls = Arc::new(AtomicU32::new(0));
        // Move aside, room, create, then two pieces: 3 and 4 are inside the copy.
        let c = Arc::clone(&calls);
        let fail = move |_, _| (c.fetch_add(1, Ordering::SeqCst) == at).then(|| io::Error::other("disk"));
        let hooks = TestHooks { fail_attempt: Some(Arc::new(fail)), during_place: Some(Arc::new(|_, _| {})), ..no_links() };
        let out = case.apply(hooks);
        assert!(matches!(out, Err(WritebackError::Io { .. })), "{at}: {out:?}");
        assert_eq!(case.content().unwrap(), b"old");
        assert_eq!(case.journal().state, JournalState::RolledBack);
        assert_no_tmp(&case.root);
    }
}

#[test]
fn without_a_journal_entry_no_name_is_taken_and_nothing_is_written() {
    for made in [false, true] {
        let case = Case::new(&format!("jw{made}"), Some(b"old"), b"new content");
        let hit = Arc::new(AtomicU32::new(0));
        let (h, target) = (Arc::clone(&hit), case.target());
        let hook = move |j: &journal::Journal| {
            let claimed = j.ops.first().and_then(|op| op.claim.as_ref()).is_some_and(|c| c.made == made && c.source.starts_with("new/"));
            if !claimed || h.fetch_add(1, Ordering::SeqCst) != 0 {
                return None;
            }
            assert_eq!(fs::metadata(&target).ok().map(|m| m.len()), made.then_some(0));
            Some(io::Error::other("data disk full"))
        };
        let out = case.apply(TestHooks { fail_journal_write: Some(Arc::new(hook)), ..no_links() });
        assert!(matches!(out, Err(WritebackError::Io { .. })), "{out:?}");
        assert!(hit.load(Ordering::SeqCst) > 0);
        assert_eq!(case.content().unwrap(), b"old");
        assert_no_tmp(&case.root);
    }
}

/// The copy is complete and the disk fails then: it does not take the place of the user's version.
#[test]
fn a_failure_after_the_last_byte_still_puts_the_users_version_back() {
    let case = Case::new("lastbyte", Some(b"old"), b"new content");
    let calls = Arc::new(AtomicU32::new(0));
    let (c, target) = (Arc::clone(&calls), case.target());
    let fail = move |_, _| {
        let complete = fs::read(&target).is_ok_and(|t| t == b"new content");
        (complete && c.fetch_add(1, Ordering::SeqCst) == 0).then(|| io::Error::other("disk"))
    };
    let save = once(|t| fs::write(t, b"saved").unwrap());
    let out = case.apply(TestHooks { fail_attempt: Some(Arc::new(fail)), before_move_aside: Some(save), ..no_links() });
    assert!(matches!(out, Err(WritebackError::Io { .. })), "{out:?}");
    assert_eq!(case.content().unwrap(), b"saved");
    assert_no_tmp(&case.root);
}

/// The half file goes only at the third try, in the rollback: the old file is not given up for it.
#[test]
fn the_rollback_removes_a_half_file_before_anything_else() {
    let case = Case::new("thirdtry", Some(b"old"), b"new content");
    let calls = Arc::new(AtomicU32::new(0));
    let (c, target) = (Arc::clone(&calls), case.target());
    let fail = move |_, _| {
        let half = fs::read(&target).is_ok_and(|t| t == b"new co");
        (half && c.fetch_add(1, Ordering::SeqCst) < 3).then(|| io::Error::other("disk"))
    };
    let hooks = TestHooks { fail_attempt: Some(Arc::new(fail)), during_place: Some(Arc::new(|_, _| {})), ..no_links() };
    let out = case.apply(hooks);
    assert!(matches!(out, Err(WritebackError::Io { .. })), "{out:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(case.content().unwrap(), b"old");
    assert_eq!(case.journal().state, JournalState::RolledBack);
    assert_no_tmp(&case.root);
}

/// A journal that still has the claim is not finished, whatever else went well.
#[test]
fn a_half_file_that_cannot_be_removed_is_reported_until_it_is() {
    let case = Case::new("stuck", Some(b"old"), b"new content");
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let fail = move |_, _| (c.fetch_add(1, Ordering::SeqCst) >= 4).then(|| io::Error::other("disk"));
    let hooks = TestHooks { fail_attempt: Some(Arc::new(fail)), during_place: Some(Arc::new(|_, _| {})), ..no_links() };
    match case.apply(hooks) {
        Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["a.txt"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(case.content().unwrap(), b"new co");
    assert_eq!(case.journal().state, JournalState::RollingBack);
    let mut open = Vec::new();
    collect_residual_temp_ops(&Journal { root: case.data.to_path_buf(), ..case.journal() }, &mut open);
    assert_eq!(open, ["a.txt"], "the claim alone makes it unfinished");
    let recovered = case.recover();
    assert!(!recovered.forward);
    assert_eq!(case.content().unwrap(), b"old");
}

/// A half file that another program holds is not taken for the user's: it stays unfinished.
#[cfg(windows)]
#[test]
fn a_half_file_that_cannot_be_read_stays_unfinished() {
    use std::os::windows::fs::OpenOptionsExt;
    let case = Case::new("locked", None, b"new content");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(case.target()).unwrap();
    let recovered = plain_writer().recover(&case.data).unwrap();
    assert_eq!(recovered[0].not_restored, ["a.txt"]);
    assert!(case.journal().ops[0].claim.is_some());
    drop(held);
    assert!(case.recover().forward);
    assert_eq!(case.content().unwrap(), b"new content");
}

/// Between the check and the move away of a half file, the user saves.
#[test]
fn a_save_while_a_half_file_is_removed_is_not_lost() {
    let case = Case::new("unclaimsave", None, b"new content");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    let hooks = TestHooks { before_unclaim: Some(once(|t| fs::write(t, b"my content").unwrap())), ..Default::default() };
    let recovered = writer(hooks).recover(&case.data).unwrap();
    assert_eq!(recovered[0].rescued.len(), 1);
    assert_eq!(case.rescued(), [b"my content"]);
}

/// A program that still has the moved file open goes on writing into it, while it is copied back
/// (the first call with all of it there) and right after (the second).
#[test]
fn a_late_write_into_the_moved_file_is_kept() {
    for at in 1..=2u32 {
        let case = Case::new(&format!("latewrite{at}"), Some(b"old"), b"new content");
        let calls = Arc::new(AtomicU32::new(0));
        let (c, root, target) = (Arc::clone(&calls), case.root.to_path_buf(), case.target());
        let late = move |_, _| {
            if fs::read(&target).is_ok_and(|t| t == b"saved") && c.fetch_add(1, Ordering::SeqCst) + 1 == at {
                let mut names = fs::read_dir(&root).unwrap().map(|e| e.unwrap().path());
                if let Some(old) = names.find(|p| p.extension().is_some_and(|e| e == "old")) {
                    fs::write(old, b"saved, and more").unwrap();
                }
            }
            None
        };
        // The first call that sees "saved" at the target is the move aside itself.
        let c = Arc::clone(&calls);
        let hooks = TestHooks {
            before_move_aside: Some(once(|t| fs::write(t, b"saved").unwrap())),
            before_place: Some(Arc::new(move |_, _| c.store(0, Ordering::SeqCst))),
            fail_attempt: Some(Arc::new(late)),
            ..no_links()
        };
        let out = case.apply(hooks);
        assert!(calls.load(Ordering::SeqCst) >= at);
        let kept = case.rescued().into_iter().chain(case.content()).any(|c| c == b"saved, and more");
        assert!(kept, "{at}: {out:?}");
        assert_no_tmp(&case.root);
    }
}

/// The user's version was copied back, and the app stopped before the moved file was removed.
#[test]
fn a_file_already_put_back_is_not_rescued_too() {
    let case = Case::new("putback", Some(b"old"), b"new content");
    let save = TestHooks { before_move_aside: Some(once(|t| fs::write(t, b"saved").unwrap())), ..crash_at(CrashPoint::AfterMovedAside(0)) };
    case.crash(save);
    let old = case.root.join(&case.journal().ops[0].old);
    fs::copy(&old, case.target()).unwrap();
    let recovered = case.recover();
    assert_eq!(recovered.kept_user, ["a.txt"]);
    assert!(recovered.rescued.is_empty(), "{recovered:?}");
    assert_eq!(case.content().unwrap(), b"saved");
}

/// As above, but the moved file is gone as well, and the user shortened theirs since.
#[test]
fn a_copy_whose_source_is_gone_was_complete() {
    let case = Case::new("gone", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    let mut j = case.journal();
    let op = &mut j.ops[0];
    fs::remove_file(case.root.join(&op.old)).unwrap();
    op.claim = Some(journal::JournalClaim { source: op.old.clone(), hash: blob_id_bytes(b"saved"), part: op.tmp.clone(), made: true });
    journal::write(&case.data.join(&case.req.id), &j).unwrap();
    fs::remove_file(case.root.join(&j.ops[0].tmp)).unwrap();
    fs::write(case.target(), b"save").unwrap();
    assert_eq!(case.recover().kept_user, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"save");
}

/// Room for either version is taken before the user's file is touched, and given back for the copy.
#[test]
fn room_for_the_larger_version_is_kept() {
    for (tag, old, new) in
        [("roomold", b"a much longer old text".as_slice(), b"new".as_slice()), ("roomnew", b"old", b"a much longer new text")]
    {
        let case = Case::new(tag, Some(old), new);
        let temporary =
            |root: &Path| fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|e| e == "tmp"));
        let root = case.root.to_path_buf();
        let hooks = TestHooks {
            before_move_aside: Some(once(move |t| {
                let room = temporary(t.parent().unwrap()).expect("a file that keeps the room");
                assert_eq!(fs::metadata(room).unwrap().len(), old.len().max(new.len()) as u64);
            })),
            during_place: Some(once(move |_| assert_eq!(temporary(&root), None))),
            ..no_links()
        };
        assert!(matches!(case.apply(hooks).unwrap(), Outcome::Applied(_)));
        assert_eq!(case.content().unwrap(), new);
    }
}

/// Putting the user's file back does not make it look freshly changed.
#[test]
fn a_file_put_back_keeps_its_time() {
    let case = Case::new("mtime", Some(b"old"), b"new content");
    let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let hooks = TestHooks {
        before_move_aside: Some(once(move |t| {
            fs::write(t, b"saved").unwrap();
            fs::OpenOptions::new().append(true).open(t).unwrap().set_modified(then).unwrap();
        })),
        ..no_links()
    };
    assert!(matches!(case.apply(hooks).unwrap(), Outcome::Conflicts(_)));
    assert_eq!(case.content().unwrap(), b"saved");
    assert_eq!(fs::metadata(case.target()).unwrap().modified().unwrap(), then);
}

/// A damaged image must not become the user's file.
#[test]
fn a_damaged_image_is_not_placed() {
    let case = Case::new("damaged", Some(b"old"), b"new content");
    let image = case.data.join(&case.req.id).join("new/0");
    let hooks = TestHooks { before_place: Some(once(move |_| fs::write(&image, b"new c0ntent").unwrap())), ..no_links() };
    let out = case.apply(hooks);
    assert!(matches!(out, Err(WritebackError::Io { .. })), "{out:?}");
    assert_eq!(case.content().unwrap(), b"old");
}

#[test]
fn a_tampered_claim_is_refused() {
    let case = Case::new("tamper", None, b"new content");
    case.crash(crash_at(CrashPoint::AfterHalfWritten(0)));
    write_file(&case.root, "mine.txt", b"mine");
    let good = case.journal();
    let jdir = case.data.join(&case.req.id);
    let before = snapshot(&case.root);
    let edits: [fn(&mut journal::JournalOp); 5] = [
        |op| op.claim.as_mut().unwrap().part = "mine.txt".into(),
        |op| op.claim.as_mut().unwrap().source = "mine.txt".into(),
        |op| op.claim.as_mut().unwrap().source = "new/../../x".into(),
        |op| op.claim.as_mut().unwrap().source = "new/1".into(),
        |op| op.exclusive = false,
    ];
    for (i, edit) in edits.iter().enumerate() {
        let mut bad = good.clone();
        edit(&mut bad.ops[0]);
        journal::write(&jdir, &bad).unwrap();
        assert!(matches!(plain_writer().recover(&case.data), Err(WritebackError::Journal(_))), "{i}");
        assert_eq!(snapshot(&case.root), before, "{i}");
    }
    journal::write(&jdir, &good).unwrap();
    assert!(case.recover().forward);
}

/// Neither way holds: refused before anything of the user's is touched.
#[test]
fn a_volume_where_an_exclusive_create_replaces_is_refused() {
    let case = Case::new("neither", Some(b"old"), b"new content");
    let before = snapshot(&case.root);
    let out = case.apply(TestHooks { no_exclusive_create: true, ..no_links() }).unwrap();
    let Outcome::Refused(refusals) = out else { panic!("{out:?}") };
    let RefusalReason::HardLinksUnsupported { message, .. } = &refusals[0].reason else { panic!("{refusals:?}") };
    assert!(message.contains("一个都没动") && !message.contains("exFAT"), "{message}");
    assert_eq!(snapshot(&case.root), before);
    assert!(!case.data.join(&case.req.id).exists());
}

#[cfg(unix)]
#[test]
fn permissions_are_as_with_hard_links() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |case: &Case| fs::metadata(case.target()).unwrap().permissions().mode() & 0o777;
    let mut case = Case::new("perm", Some(b"old"), b"new content");
    fs::set_permissions(case.target(), fs::Permissions::from_mode(0o640)).unwrap();
    case.req.changes[0].new_mode = Some(MODE_EXEC);
    assert!(matches!(case.apply(no_links()).unwrap(), Outcome::Applied(_)));
    assert_eq!(mode(&case), 0o751);

    let case = Case::new("perm2", Some(b"old"), b"new content");
    fs::set_permissions(case.target(), fs::Permissions::from_mode(0o600)).unwrap();
    let hooks = TestHooks { before_move_aside: Some(once(|t| fs::write(t, b"saved").unwrap())), ..no_links() };
    assert!(matches!(case.apply(hooks).unwrap(), Outcome::Conflicts(_)));
    assert_eq!((case.content().unwrap().as_slice(), mode(&case)), (b"saved".as_slice(), 0o600));
}
