//! L5b: writing back on a volume without hard links (exFAT, FAT32, some network shares), where files
//! get their names with a rename that replaces nothing. The volume is simulated by refusing links;
//! the rename itself is the real one.
use super::*;
use crate::local::journal::{self, JournalState, OpStatus};
use crate::util::test_dir;
use std::fs;
use std::io::{self, Write};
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

/// The user saves `bytes` right before their file is moved aside.
fn late_save(bytes: &'static [u8]) -> Option<PathHook> {
    Some(once(move |t| fs::write(t, bytes).unwrap()))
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

    /// Finishes the journal; it is closed afterwards.
    fn recover(&self) -> Recovered {
        let mut all = writer(no_links()).recover(&self.data).unwrap();
        assert_eq!(all.len(), 1);
        assert!(plain_writer().recover(&self.data).unwrap().is_empty());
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

    /// The path of a temporary file of the op.
    fn beside(&self, name: fn(&journal::JournalOp) -> &String) -> PathBuf {
        self.root.join(name(&self.journal().ops[0]))
    }

    fn rescued(&self) -> Vec<Vec<u8>> {
        let dir = self.data.join(&self.req.id).join("rescued");
        fs::read_dir(dir).map(|rd| rd.map(|e| fs::read(e.unwrap().path()).unwrap()).collect()).unwrap_or_default()
    }
}

#[test]
fn a_volume_without_hard_links_is_written_and_undone() {
    let (root, data, src) = (test_dir("l5b-all-r"), test_dir("l5b-all-d"), test_dir("l5b-all-s"));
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
    assert!(j.ops.iter().all(|op| op.by_rename && op.status == OpStatus::Done));

    let undo = undo_request(&data.join("l5b_all"), "l5b_all_undo").unwrap();
    let out = writer(no_links()).apply(&data, &undo).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
    assert_eq!(snapshot(&root), before);
}

/// A folder with hard links keeps the way it had, and its journal has not even the new key.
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
    assert_eq!(j.ops.iter().map(|op| op.by_rename).collect::<Vec<_>>(), [false, true]);
    let text = fs::read_to_string(data.join("l5b_mix/journal.json")).unwrap();
    assert_eq!(text.matches("byRename").count(), 1);
    assert_eq!(fs::read(root.join("stick/new/b.txt")).unwrap(), b"new b");
}

/// Nothing at the target, or something of the user's that came at the very last moment.
#[test]
fn a_file_created_right_before_the_name_is_taken_is_kept() {
    for (tag, old) in [("raceadd", None), ("racemod", Some(b"old".as_slice()))] {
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

/// The user saved at the last moment, and creates the file again while their version is put back.
#[test]
fn a_file_created_while_the_users_version_is_put_back_is_kept() {
    let case = Case::new("m6", Some(b"old"), b"new content");
    let places = Arc::new(AtomicU32::new(0));
    let hooks = TestHooks {
        before_move_aside: late_save(b"first save"),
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
    assert_no_tmp(&case.root);
}

/// Nobody ever sees a part of a file: at every step the target is absent or complete.
#[test]
fn the_target_is_never_half_written() {
    let new: Vec<u8> = (0..300_000u32).map(|i| (i % 249) as u8).collect();
    let case = Case::new("whole", Some(b"old"), &new);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (s, target, whole) = (Arc::clone(&seen), case.target(), new.clone());
    let look = move |_, _| {
        let now = fs::read(&target).ok();
        assert!(now.is_none() || now.as_deref() == Some(b"old") || now.as_ref() == Some(&whole), "{:?}", now.map(|n| n.len()));
        s.lock().unwrap().push(now.is_some());
        None
    };
    // Complete, with its content checked, before it gets the name.
    let (root, staged) = (case.root.to_path_buf(), new.clone());
    let check = once(move |t: &Path| {
        assert!(!t.exists());
        let tmp = fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|e| e == "tmp"));
        assert_eq!(fs::read(tmp.unwrap()).unwrap(), staged);
    });
    let out = case.apply(TestHooks { fail_attempt: Some(Arc::new(look)), before_place: Some(check), ..no_links() }).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
    assert_eq!(*seen.lock().unwrap(), [true, false, true], "move aside, place, remove the old one");
}

/// A program (one that logs, say) that has the user's file open all the time goes on writing after its
/// file was moved aside and put back: every line lands in the file under the user's name.
#[test]
fn a_program_with_the_file_open_writes_on_after_it_is_put_back() {
    // Through `apply` (saved at the last moment), a failed placement, a deletion, and `recover`.
    for way in ["m6", "place", "delete", "recover"] {
        let mut case = Case::new(&format!("open{way}"), Some(b"old\n"), b"new content");
        if way == "delete" {
            case.req.changes = vec![mk_delete("a.txt", blob_id_bytes(b"old\n"))];
        }
        let program = Arc::new(Mutex::new(None));
        let p = Arc::clone(&program);
        let open = once(move |t: &Path| {
            let mut file = fs::OpenOptions::new().append(true).open(t).unwrap();
            if way != "place" {
                file.write_all(b"one\n").unwrap();
            }
            *p.lock().unwrap() = Some(file);
        });
        let mut hooks = TestHooks { before_move_aside: Some(open), ..no_links() };
        match way {
            "place" => {
                let calls = AtomicU32::new(0);
                hooks.fail_attempt =
                    Some(Arc::new(move |_, _| (calls.fetch_add(1, Ordering::SeqCst) == 1).then(|| io::Error::other("disk"))));
                assert!(matches!(case.apply(hooks), Err(WritebackError::Io { .. })));
            }
            "recover" => {
                case.crash(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..hooks });
                assert_eq!(case.recover().kept_user, ["a.txt"]);
            }
            _ => assert!(matches!(case.apply(hooks).unwrap(), Outcome::Conflicts(_))),
        }
        let mut file = program.lock().unwrap().take().unwrap();
        file.write_all(b"two\n").unwrap();
        drop(file);
        let expected: &[u8] = if way == "place" { b"old\ntwo\n" } else { b"old\none\ntwo\n" };
        assert_eq!(case.content().unwrap(), expected, "{way}");
        assert_no_tmp(&case.root);
    }
}

/// A file the user saved while the one before it was written is not even moved aside for a moment.
#[test]
fn a_file_saved_before_its_turn_is_not_moved_at_all() {
    for vol in [Vol::Links, Vol::NoLinks] {
        let tag = format!("l5b-turn{vol:?}");
        let (root, data, src) = (test_dir(&format!("{tag}-r")), test_dir(&format!("{tag}-d")), test_dir(&format!("{tag}-s")));
        let ha = write_file(&root, "a.txt", b"old a");
        let hb = write_file(&root, "b.txt", b"old b");
        let (sa, na) = write_src(&src, "a", b"new a");
        let (sb, nb) = write_src(&src, "b", b"new b");
        let req = mk_req("l5b_turn", &root, vec![mk_modify("a.txt", ha, sa, na), mk_modify("b.txt", hb, sb, nb)]);
        let (moved, b) = (Arc::new(Mutex::new(Vec::new())), root.join("b.txt"));
        let m = Arc::clone(&moved);
        let hooks = TestHooks {
            before_place: Some(once(move |_| fs::write(&b, b"saved").unwrap())),
            before_move_aside: Some(Arc::new(move |k, _| m.lock().unwrap().push(k))),
            ..vol.hooks()
        };
        let out = writer(hooks).apply(&data, &req).unwrap();
        assert!(matches!(out, Outcome::Conflicts(_)), "{out:?}");
        assert!(!moved.lock().unwrap().contains(&1), "{vol:?}");
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old a");
        assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"saved");
        assert_no_tmp(&root);
    }
}

/// Putting the user's file back does not touch it.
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

/// The rename happened and the app stopped before the journal said so, for every rename there is.
#[test]
fn a_rename_the_journal_does_not_know_of_yet_is_seen_by_recover() {
    // The new content has its name.
    for (i, old) in [None, Some(b"old".as_slice())].into_iter().enumerate() {
        let case = Case::new(&format!("placed{i}"), old, b"new content");
        case.crash(crash_at(CrashPoint::AfterPlaced(0)));
        assert_eq!(case.content().unwrap(), b"new content");
        assert!(!case.beside(|op| &op.tmp).exists());
        assert!(case.recover().forward);
        assert_eq!(case.content().unwrap(), b"new content");
        assert_no_tmp(&case.root);
    }
    // The user's version is back.
    let case = Case::new("back", Some(b"old"), b"new content");
    case.crash(TestHooks { before_move_aside: late_save(b"saved"), ..crash_at(CrashPoint::InRevert(0)) });
    fs::rename(case.beside(|op| &op.old), case.target()).unwrap();
    let recovered = case.recover();
    assert_eq!(recovered.kept_user, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"saved");
    assert_no_tmp(&case.root);
}

/// After a power cut both names of a rename can be there, with one content on the disk for the two.
/// Neither is deleted, and the journal is closed all the same.
#[test]
fn a_file_with_two_names_after_a_power_cut_keeps_both() {
    // The new content, got its name: goes forward.
    let case = Case::new("twonew", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterPlaced(0)));
    let tmp = case.beside(|op| &op.tmp);
    fs::write(&tmp, b"new content").unwrap();
    let recovered = case.recover();
    assert!(recovered.forward && recovered.not_restored.is_empty(), "{recovered:?}");
    assert_eq!(recovered.left, [case.journal().ops[0].tmp.clone()], "and is told of");
    assert_eq!(case.journal().ops[0].left, recovered.left, "also after a restart");
    assert_eq!((case.content().unwrap(), fs::read(&tmp).unwrap()), (b"new content".to_vec(), b"new content".to_vec()));
    assert!(!case.beside(|op| &op.old).exists(), "the old file shares nothing");

    // The old one, moved aside: stays the old one.
    let case = Case::new("twoold", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    fs::write(case.target(), b"old").unwrap();
    let recovered = case.recover();
    assert!(!recovered.forward && recovered.not_restored.is_empty() && recovered.kept_user.is_empty(), "{recovered:?}");
    assert_eq!((case.content().unwrap(), fs::read(case.beside(|op| &op.old)).unwrap()), (b"old".to_vec(), b"old".to_vec()));
    assert!(!case.beside(|op| &op.tmp).exists());

    // The user's, put back.
    let case = Case::new("twouser", Some(b"old"), b"new content");
    case.crash(TestHooks { before_move_aside: late_save(b"saved"), ..crash_at(CrashPoint::InRevert(0)) });
    fs::write(case.target(), b"saved").unwrap();
    assert_eq!(case.recover().kept_user, ["a.txt"]);
    assert_eq!((case.content().unwrap(), fs::read(case.beside(|op| &op.old)).unwrap()), (b"saved".to_vec(), b"saved".to_vec()));

    // The new content twice, but all of it is to be undone: the user's file comes back, and what shares its
    // content with another stays under our names.
    let case = Case::new("tworoll", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterPlaced(0)));
    let mut j = case.journal();
    j.state = JournalState::RollingBack;
    journal::write(&case.data.join(&case.req.id), &j).unwrap();
    fs::write(case.beside(|op| &op.tmp), b"new content").unwrap();
    let recovered = case.recover();
    assert!(recovered.restored == ["a.txt"] && recovered.kept_user.is_empty() && recovered.lost.is_empty(), "{recovered:?}");
    assert_eq!(case.content().unwrap(), b"old");
    assert!(recovered.left.contains(&j.ops[0].tmp), "{recovered:?}");
    for name in &recovered.left {
        assert_eq!(fs::read(case.root.join(name)).unwrap(), b"new content", "not the only copy of anything");
    }
}

/// A target that cannot be read now may be the same file: nothing is deleted until it can.
#[cfg(windows)]
#[test]
fn a_target_that_cannot_be_read_stays_unfinished() {
    use std::os::windows::fs::OpenOptionsExt;
    let case = Case::new("locked", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterPlaced(0)));
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(case.target()).unwrap();
    let recovered = writer(no_links()).recover(&case.data).unwrap();
    assert_eq!(recovered[0].not_restored, ["a.txt"]);
    assert!(case.beside(|op| &op.old).exists());
    drop(held);
    assert!(case.recover().forward);
    assert_eq!(case.content().unwrap(), b"new content");
    assert_no_tmp(&case.root);
}

/// Files that are not equal, and empty ones, share nothing: the registered name goes.
#[test]
fn other_files_beside_the_target_are_cleaned_up_as_ever() {
    let case = Case::new("empties", Some(b""), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    fs::write(case.target(), b"").unwrap();
    assert!(case.recover().forward);
    assert_eq!(case.content().unwrap(), b"new content");
    assert_no_tmp(&case.root);

    let case = Case::new("differ", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterPlaced(0)));
    fs::write(case.beside(|op| &op.tmp), b"something").unwrap();
    assert!(case.recover().forward);
    assert_eq!(case.rescued(), [b"something"]);
    assert_no_tmp(&case.root);
}

/// Removes what a power cut in the middle of a rename loses: the target and O.
fn lose(case: &Case) {
    for path in [case.target(), case.beside(|op| &op.old)] {
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
}

/// After a power cut the user's file can be under neither name: moved aside, being replaced, or being
/// put back. It comes back from the backup, and nobody says that a version of theirs was kept.
#[test]
fn a_file_that_a_power_cut_lost_comes_back_from_the_backup() {
    for (tag, point) in
        [("moved", CrashPoint::AfterMovedAside(0)), ("placed", CrashPoint::AfterPlaced(0)), ("reverted", CrashPoint::InRevert(0))]
    {
        let case = Case::new(&format!("lost{tag}"), Some(b"old"), b"new content");
        let save = if tag == "reverted" { late_save(b"saved") } else { None };
        case.crash(TestHooks { before_move_aside: save, ..crash_at(point) });
        lose(&case);
        let recovered = case.recover();
        assert_eq!(recovered.from_backup, ["a.txt"], "{tag}");
        assert!(!recovered.forward && recovered.kept_user.is_empty() && recovered.lost.is_empty(), "{recovered:?}");
        assert_eq!(case.content().unwrap(), b"old", "{tag}");
        assert_no_tmp(&case.root);
    }
}

/// The same for a file to be deleted, which the user saved at the last moment, and one that was added.
/// Without the mark both would look like deletions that are done.
#[test]
fn a_deletion_that_lost_the_users_file_on_the_way_back_is_not_done() {
    let mut case = Case::new("lostdel", Some(b"old"), b"");
    case.req.changes = vec![mk_delete("a.txt", blob_id_bytes(b"old"))];
    case.crash(TestHooks { before_move_aside: late_save(b"saved"), ..crash_at(CrashPoint::InRevert(0)) });
    // Stopped by a busy disk while putting it back, and then the power goes.
    let busy = TestHooks { fail_attempt: Some(Arc::new(|_, _| Some(io::Error::other("disk")))), ..no_links() };
    assert_eq!(writer(busy).recover(&case.data).unwrap()[0].not_restored, ["a.txt"]);
    assert_eq!(fs::read(case.beside(|op| &op.old)).unwrap(), b"saved");
    lose(&case);
    assert_eq!(case.recover().from_backup, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"old");

    // A deletion that is done is done.
    let mut case = Case::new("donedel", Some(b"old"), b"");
    case.req.changes = vec![mk_delete("a.txt", blob_id_bytes(b"old"))];
    case.crash(crash_at(CrashPoint::AfterOp(0)));
    let recovered = case.recover();
    assert!(recovered.forward && recovered.from_backup.is_empty() && recovered.lost.is_empty(), "{recovered:?}");
    assert_eq!(case.content(), None);
}

/// No backup, or a damaged one: that is said, and a damaged one is not passed off as the file.
#[test]
fn a_file_that_is_lost_with_its_backup_is_reported_lost() {
    for damaged in [false, true] {
        let case = Case::new(&format!("lostall{damaged}"), Some(b"old"), b"new content");
        case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
        lose(&case);
        let pre = case.data.join(&case.req.id).join("pre/0");
        if damaged {
            fs::write(pre, b"0ld").unwrap()
        } else {
            fs::remove_file(pre).unwrap()
        }
        let recovered = case.recover();
        assert_eq!(recovered.lost, ["a.txt"]);
        assert!(recovered.kept_user.is_empty() && recovered.from_backup.is_empty(), "{recovered:?}");
        assert_eq!(case.content(), None);
        assert_no_tmp(&case.root);
    }
}

/// Making it anew replaces nothing, and a recovery that did not get to its end does not forget it.
#[test]
fn making_a_lost_file_anew_is_as_careful_as_the_rest() {
    let case = Case::new("anewtaken", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    lose(&case);
    let hooks = TestHooks { before_place: Some(once(|t| fs::write(t, b"").unwrap())), ..no_links() };
    let recovered = writer(hooks).recover(&case.data).unwrap().remove(0);
    assert_eq!(recovered.kept_user, ["a.txt"]);
    assert!(recovered.from_backup.is_empty(), "{recovered:?}");
    assert_eq!(case.content().unwrap(), b"");
    assert_no_tmp(&case.root);

    // Even if what they made is the same as the backup.
    let case = Case::new("anewsame", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    lose(&case);
    let hooks = TestHooks { before_place: Some(once(|t| fs::write(t, b"old").unwrap())), ..no_links() };
    let recovered = writer(hooks).recover(&case.data).unwrap().remove(0);
    assert!(recovered.from_backup.is_empty() && recovered.lost.is_empty(), "{recovered:?}");
    assert_eq!(case.content().unwrap(), b"old");

    let case = Case::new("anewtwice", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    lose(&case);
    let hooks = TestHooks { fail_sync_dir: Some(Arc::new(|_| Some(io::Error::other("sync")))), ..no_links() };
    assert_eq!(writer(hooks).recover(&case.data).unwrap()[0].not_restored, ["a.txt"]);
    assert_eq!(case.recover().from_backup, ["a.txt"]);
    assert_eq!(case.content().unwrap(), b"old");
}

/// The user deleted a file whose turn had not come: theirs to decide.
#[test]
fn a_file_the_user_deleted_is_not_made_anew() {
    let case = Case::new("deleted", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterJournal));
    lose(&case);
    let recovered = case.recover();
    assert_eq!(recovered.kept_user, ["a.txt"]);
    assert!(recovered.from_backup.is_empty(), "{recovered:?}");
    assert_eq!(case.content(), None);
}

/// What the first version of this did wrong by writing under the user's name: garbage or a part of the
/// new content is only ever under our own name, an empty file under the user's is theirs.
#[test]
fn garbage_after_a_power_cut_goes_and_the_users_files_stay() {
    for (tag, bytes) in [("part", b"new con".as_slice()), ("garbage", b"stale disk garbage"), ("empty", b"")] {
        let case = Case::new(&format!("tmp{tag}"), Some(b"old"), b"new content");
        case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
        fs::write(case.beside(|op| &op.tmp), bytes).unwrap();
        let mut j = case.journal();
        j.state = JournalState::RollingBack;
        journal::write(&case.data.join(&case.req.id), &j).unwrap();
        case.recover();
        assert_eq!(case.content().unwrap(), b"old", "{tag}");
        assert_no_tmp(&case.root);
    }
    for (tag, old) in [("add", None), ("mod", Some(b"old".as_slice()))] {
        let case = Case::new(&format!("user0{tag}"), old, b"new content");
        case.crash(crash_at(if old.is_some() { CrashPoint::AfterMovedAside(0) } else { CrashPoint::AfterStaged(0) }));
        fs::write(case.target(), b"").unwrap();
        assert_eq!(case.recover().kept_user, ["a.txt"], "{tag}");
        assert_eq!(case.content().unwrap(), b"", "{tag}");
        assert_no_tmp(&case.root);
    }
}

/// A program that does not know `byRename` tries a hard link, and leaves everything as it is.
#[test]
fn a_program_that_does_not_know_the_new_key_loses_nothing() {
    let case = Case::new("older", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterMovedAside(0)));
    let path = case.data.join(&case.req.id).join("journal.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["ops"][0].as_object_mut().unwrap().remove("byRename"), Some(true.into()));
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(!case.journal().ops[0].by_rename, "as in every journal from before");
    assert_eq!(writer(no_links()).recover(&case.data).unwrap()[0].not_restored, ["a.txt"]);
    assert_eq!(fs::read(case.beside(|op| &op.old)).unwrap(), b"old");
}

/// A file somebody put under the name O is not replaced by moving the target there.
#[test]
fn moving_aside_replaces_nothing() {
    let case = Case::new("aside", Some(b"old"), b"new content");
    let root = case.root.to_path_buf();
    let names = case.data.join(&case.req.id);
    let hook = once(move |_: &Path| {
        // Between the check of the name and the rename: the first attempt fails, the second is late.
        let old = &journal::read(&names).unwrap().ops[0].old;
        fs::write(root.join(old), b"theirs").unwrap();
    });
    let seen = Arc::new(Mutex::new(false));
    let s = Arc::clone(&seen);
    let hooks = TestHooks {
        fail_attempt: Some(Arc::new(move |k, _| {
            if !std::mem::replace(&mut *s.lock().unwrap(), true) {
                hook(k, Path::new(""));
            }
            None
        })),
        ..no_links()
    };
    let out = case.apply(hooks);
    assert!(out.is_err(), "{out:?}");
    assert_eq!(case.content().unwrap(), b"old");
    assert!(case.rescued().contains(&b"theirs".to_vec()));
}

/// The journal is not closed before the folder says that the names are on the disk.
#[test]
fn a_folder_that_does_not_sync_keeps_the_journal_open() {
    // From the call number `from` on.
    let failing = |case: &Case, from: u32, hooks: TestHooks| {
        let (root, calls) = (case.root.to_path_buf(), AtomicU32::new(0));
        let fail = move |dir: &Path| (dir == root && calls.fetch_add(1, Ordering::SeqCst) >= from).then(|| io::Error::other("sync"));
        TestHooks { fail_sync_dir: Some(Arc::new(fail)), ..hooks }
    };
    // In the rollback: it still worked when the folder was probed.
    let case = Case::new("syncroll", Some(b"old"), b"new content");
    match case.apply(failing(&case, 1, TestHooks { before_move_aside: late_save(b"saved"), ..no_links() })) {
        Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["a.txt"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(case.content().unwrap(), b"saved");
    // In `recover`, forward and back.
    for (tag, crash) in [("syncfwd", CrashPoint::AfterPlaced(0)), ("syncback", CrashPoint::InRevert(0))] {
        let case = Case::new(tag, Some(b"old"), b"new content");
        let save = if tag == "syncback" { late_save(b"saved") } else { None };
        case.crash(TestHooks { before_move_aside: save, ..crash_at(crash) });
        let recovered = writer(failing(&case, 0, no_links())).recover(&case.data).unwrap();
        assert_eq!(recovered[0].not_restored, ["a.txt"], "{tag}");
        assert!(!matches!(case.journal().state, JournalState::Recovered));
        assert!(case.recover().not_restored.is_empty());
        assert_no_tmp(&case.root);
    }
}

/// A damaged image must not become the user's file, and nothing waits for one for ever.
#[test]
fn a_damaged_image_is_not_placed() {
    for old in [None, Some(b"old".as_slice())] {
        let case = Case::new(&format!("damaged{}", old.is_some()), old, b"new content");
        case.crash(crash_at(CrashPoint::AfterJournal));
        fs::write(case.data.join(&case.req.id).join("new/0"), b"new c0ntent").unwrap();
        // It will not get any better, so the write-back is taken back.
        let told = writer(no_links()).recover(&case.data).unwrap().remove(0);
        assert!(!told.forward && told.completed.is_empty() && told.not_restored.is_empty(), "{told:?}");
        assert_eq!(case.content().as_deref(), old);
        assert_no_tmp(&case.root);
    }
}

/// Neither way holds: refused before anything of the user's is touched, and nothing is left behind.
#[test]
fn a_volume_that_allows_neither_way_is_refused() {
    for rename in [TestRename::Unsupported, TestRename::Replaces, TestRename::OnlyRefuses, TestRename::RefusesVaguely] {
        let case = Case::new(&format!("neither{rename:?}"), Some(b"old"), b"new content");
        let before = snapshot(&case.root);
        let out = case.apply(TestHooks { rename, ..no_links() }).unwrap();
        let Outcome::Refused(refusals) = out else { panic!("{rename:?} {out:?}") };
        let RefusalReason::HardLinksUnsupported { message, .. } = &refusals[0].reason else { panic!("{refusals:?}") };
        assert!(message.contains("一个都没动") && message.contains("苹果电脑") && !message.contains("或 U 盘上"), "{message}");
        assert_eq!(snapshot(&case.root), before, "{rename:?}");
        assert_eq!(fs::read_dir(&case.root).unwrap().count(), 1);
        assert!(!case.data.join(&case.req.id).exists());
    }
}

/// A folder that never says that its names are on the disk would keep the journal open for ever: refused
/// before anything is touched, with a reason of its own. The folder of every change is asked.
#[test]
fn a_volume_whose_folders_never_sync_is_refused() {
    for sub in [false, true] {
        let mut case = Case::new(&format!("neversync{sub}"), Some(b"old"), b"new content");
        let bad = if sub { case.root.join("sub") } else { case.root.to_path_buf() };
        if sub {
            let hash = write_file(&case.root, "sub/b.txt", b"old b");
            case.req.changes.push(mk_delete("sub/b.txt", hash));
        }
        let before = snapshot(&case.root);
        let hooks = TestHooks { fail_sync_dir: Some(Arc::new(move |dir| (dir == bad).then(|| io::Error::other("ENOTSUP")))), ..no_links() };
        let out = case.apply(hooks).unwrap();
        let Outcome::Refused(refusals) = out else { panic!("{sub} {out:?}") };
        let RefusalReason::HardLinksUnsupported { dir, message } = &refusals[0].reason else { panic!("{refusals:?}") };
        assert_eq!(dir, if sub { "sub" } else { "" });
        assert!(message.contains("一个都没动") && message.contains("存稳"), "{message}");
        assert_eq!(snapshot(&case.root), before, "{sub}: something is left or changed");
        assert!(!case.data.join(&case.req.id).exists(), "{sub}: a journal is left");
    }
}

/// Any other failure of the link says nothing about the volume: an error, not the other way.
#[test]
fn a_link_that_fails_for_another_reason_is_an_error() {
    let case = Case::new("otherlink", Some(b"old"), b"new content");
    let out = case.apply(TestHooks { probe_link_error: Some(io::ErrorKind::Other), ..no_links() });
    assert!(out.is_err(), "{out:?}");
    assert_eq!(case.content().unwrap(), b"old");
    assert_eq!(fs::read_dir(&case.root).unwrap().count(), 1);
}

/// A folder that becomes a link while the one before it is tried: nothing is made where it leads.
#[test]
fn a_folder_swapped_for_a_link_is_not_probed() {
    let (root, data, src, outside) = (test_dir("l5b-swap-r"), test_dir("l5b-swap-d"), test_dir("l5b-swap-s"), test_dir("l5b-swap-o"));
    let ha = write_file(&root, "a.txt", b"old a");
    let hb = write_file(&root, "sub/b.txt", b"old b");
    let (sa, na) = write_src(&src, "a", b"new a");
    let (sb, nb) = write_src(&src, "b", b"new b");
    let req = mk_req("l5b_swap", &root, vec![mk_modify("a.txt", ha, sa, na), mk_modify("sub/b.txt", hb, sb, nb)]);
    let (sub, led_to) = (root.join("sub"), outside.to_path_buf());
    let probed = Arc::new(Mutex::new(Vec::new()));
    let p = Arc::clone(&probed);
    let hook = move |dir: &str, _: &Path| {
        p.lock().unwrap().push(dir.to_string());
        if dir.is_empty() {
            fs::remove_dir_all(&sub).unwrap();
            make_dir_link(&sub, &led_to);
        }
    };
    let out = writer(TestHooks { before_probe_link: Some(Arc::new(hook)), ..no_links() }).apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Refused(vec![Refusal { path: "sub".into(), reason: RefusalReason::Link }]));
    assert_eq!(*probed.lock().unwrap(), [""], "the link is not even tried");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old a");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

/// The name for the second probe file is taken: that file is not tried on.
#[test]
fn a_file_under_the_probe_name_is_not_touched() {
    let case = Case::new("probename", Some(b"old"), b"new content");
    let taken = Arc::new(Mutex::new(None));
    let t = Arc::clone(&taken);
    let hook = move |_: &str, dst: &Path| {
        fs::write(dst, b"theirs").unwrap();
        *t.lock().unwrap() = Some(dst.to_path_buf());
    };
    let out = case.apply(TestHooks { before_probe_link: Some(Arc::new(hook)), ..no_links() }).unwrap();
    assert!(matches!(out, Outcome::Refused(_)), "{out:?}");
    let taken = taken.lock().unwrap().clone().unwrap();
    assert_eq!(fs::read(taken).unwrap(), b"theirs");
    assert_eq!(fs::read_dir(&case.root).unwrap().count(), 2);
}

/// Stopped with both probe files there, or unable to remove one.
#[test]
fn probe_files_are_removed_or_reported() {
    let case = Case::new("probecrash", Some(b"old"), b"new content");
    case.crash(crash_at(CrashPoint::AfterProbeLinked(0)));
    assert_eq!(fs::read_dir(&case.root).unwrap().count(), 3);
    assert_eq!(case.recover().tmp_removed.len(), 2);
    assert_eq!(fs::read_dir(&case.root).unwrap().count(), 1);

    for at in 0..2u32 {
        let case = Case::new(&format!("probestuck{at}"), Some(b"old"), b"new content");
        let calls = AtomicU32::new(0);
        let fail = move |_: &Path| (calls.fetch_add(1, Ordering::SeqCst) == at).then(|| io::Error::other("stuck"));
        let out = case.apply(TestHooks { fail_probe_remove: Some(Arc::new(fail)), ..no_links() });
        let Err(WritebackError::Unfinished { not_restored, .. }) = out else { panic!("{out:?}") };
        assert_eq!(not_restored.len(), 1);
        assert!(case.root.join(&not_restored[0]).exists(), "{at}");
        assert_eq!(fs::read_dir(&case.root).unwrap().count(), 2);
        case.recover();
        assert_eq!(fs::read_dir(&case.root).unwrap().count(), 1);
        assert_eq!(case.content().unwrap(), b"old");
    }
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
    // Who cannot read it gets no right to run it either.
    assert_eq!(mode(&case), 0o750);

    let case = Case::new("perm2", Some(b"old"), b"new content");
    fs::set_permissions(case.target(), fs::Permissions::from_mode(0o600)).unwrap();
    let hooks = TestHooks { before_move_aside: late_save(b"saved"), ..no_links() };
    assert!(matches!(case.apply(hooks).unwrap(), Outcome::Conflicts(_)));
    assert_eq!((case.content().unwrap().as_slice(), mode(&case)), (b"saved".as_slice(), 0o600));
}
