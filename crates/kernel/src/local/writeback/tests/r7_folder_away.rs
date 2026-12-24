//! L5b-R3: the folder, or a folder in it, is not where it was in the middle of a write-back (a stick that
//! is pulled out, a folder that is moved, or that gives way to a link). What was half done there is not
//! put back, is said so, and is put back once the folder is in its place again.

use super::*;
use crate::local::journal::{self, JournalState, OpStatus, Phase};
use crate::util::{TestDir, test_dir};
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NEW: &[u8] = b"new content";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gone {
    /// The stick is pulled out.
    Root,
    /// The folder of the file is moved.
    Sub,
    /// The same, and a link to a folder with a file of the same name is in its place.
    Link,
}

/// `sub/a.txt` is changed (`mod`), deleted (`del`) or added (`add`).
struct Case {
    base: TestDir,
    data: TestDir,
    src: TestDir,
    req: Request,
}

impl Case {
    fn new(kind: &str) -> Case {
        let (base, data, src) = (test_dir("r7-base"), test_dir("r7-data"), test_dir("r7-src"));
        let root = base.join("root");
        write_file(&root, "sub/other.txt", b"other");
        write_file(&base, "outside/a.txt", b"outside");
        let (s, n) = write_src(&src, "a", NEW);
        let change = match kind {
            "mod" => mk_modify("sub/a.txt", write_file(&root, "sub/a.txt", b"old"), s, n),
            "del" => mk_delete("sub/a.txt", write_file(&root, "sub/a.txt", b"old")),
            _ => mk_add("sub/a.txt", s, n),
        };
        let req = mk_req("r7", &root, vec![change]);
        Case { base, data, src, req }
    }

    fn root(&self) -> PathBuf {
        self.base.join("root")
    }

    /// Takes the folder away.
    fn take(&self, gone: Gone) -> impl Fn() + Send + Sync + 'static {
        let (from, to) = (if gone == Gone::Root { self.root() } else { self.root().join("sub") }, self.base.join("away"));
        let outside = self.base.join("outside");
        move || {
            fs::rename(&from, &to).unwrap();
            if gone == Gone::Link {
                make_dir_link(&from, &outside);
            }
        }
    }

    /// Puts it into its place again.
    fn bring_back(&self, gone: Gone) {
        let from = if gone == Gone::Root { self.root() } else { self.root().join("sub") };
        if gone == Gone::Link {
            fs::remove_dir(&from).or_else(|_| fs::remove_file(&from)).unwrap();
        }
        fs::rename(self.base.join("away"), &from).unwrap();
    }

    fn content(&self) -> Option<Vec<u8>> {
        fs::read(self.root().join("sub/a.txt")).ok()
    }

    fn journal(&self) -> journal::Journal {
        journal::read(&self.data.join("r7")).unwrap()
    }

    fn outside_is_untouched(&self) {
        let found = snapshot(&self.base.join("outside"));
        assert_eq!(found, [("a.txt".to_string(), b"outside".to_vec())].into(), "another folder was changed");
    }

    /// Nothing is closed, whatever is asked for, while the folder is away.
    fn stays_open(&self, vol: Vol, label: &str) {
        for wanted in [true, false] {
            let (_, told) = writer(vol.hooks()).recover_each(&self.data, |_| wanted).unwrap().remove(0);
            match told {
                Ok(done) => assert!(!done.not_restored.is_empty() && done.kept_user.is_empty(), "{label}: {done:?}"),
                Err(WritebackError::Elsewhere(half)) => assert_eq!(half, ["sub/a.txt"], "{label}"),
                Err(other) => panic!("{label}: {other:?}"),
            }
            assert!(self.journal().is_open(), "{label}: closed by a recovery that saw nothing");
        }
        self.outside_is_untouched();
    }
}

/// `act` once, at the first call.
fn once(act: impl Fn() + Send + Sync + 'static) -> Option<PathHook> {
    let done = AtomicBool::new(false);
    Some(Arc::new(move |_, _| {
        if !done.swap(true, Ordering::SeqCst) {
            act();
        }
    }))
}

const VOLS: [Vol; 2] = [Vol::Links, Vol::NoLinks];
const GONE: [Gone; 3] = [Gone::Root, Gone::Sub, Gone::Link];

// The heart of it: whatever is taken away at whatever step, the rollback right after does not say that
// everything is as before, and with the folder in its place again it is.
#[test]
fn a_rollback_with_the_stick_pulled_out_is_not_over() {
    not_over_without(Gone::Root);
}

#[test]
fn a_rollback_that_does_not_find_the_folder_of_the_file_is_not_over() {
    not_over_without(Gone::Sub);
}

#[test]
fn a_rollback_that_finds_a_link_in_place_of_the_folder_is_not_over() {
    not_over_without(Gone::Link);
}

fn not_over_without(gone: Gone) {
    for vol in VOLS {
        for (kind, when) in [
            ("mod", "aside"),
            ("mod", "place"),
            ("mod", "verify"),
            ("mod", "revert"),
            ("del", "aside"),
            ("del", "verify"),
            ("add", "place"),
        ] {
            let label = format!("{vol:?} {gone:?} {kind} {when}");
            let case = Case::new(kind);
            let mut hooks = vol.hooks();
            let take = once(case.take(gone));
            match when {
                "aside" => hooks.before_move_aside = take,
                "place" => hooks.before_place = take,
                "verify" => hooks.before_verify = take,
                _ => {
                    // The user saved at the last moment, and their file is about to be put back.
                    let users = case.root().join("sub/a.txt");
                    hooks.before_move_aside = once(move || fs::write(&users, b"saved").unwrap());
                    hooks.before_revert_move = take;
                }
            }
            let out = writer(hooks).apply(&case.data, &case.req);
            case.outside_is_untouched();
            // A deletion that had not begun has nothing to put back.
            let nothing_begun = (kind, when, gone) == ("del", "aside", Gone::Sub);
            if nothing_begun {
                assert!(out.is_err() && case.journal().state == JournalState::RolledBack, "{label}: {out:?}");
            } else {
                match out {
                    Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["sub/a.txt"], "{label}"),
                    other => panic!("{label}: {other:?}"),
                }
                let journal = case.journal();
                assert!(journal.is_open() && journal.ops[0].status != OpStatus::Kept, "{label}: {journal:?}");
                case.stays_open(vol, &label);
            }
            case.bring_back(gone);
            let told = writer(vol.hooks()).recover(&case.data).unwrap();
            assert_eq!(told.len(), usize::from(!nothing_begun), "{label}");
            assert!(told.iter().all(|r| r.not_restored.is_empty() && r.lost.is_empty() && r.from_backup.is_empty()), "{label}: {told:?}");
            let expected: Option<&[u8]> = match (kind, when) {
                (_, "revert") => Some(b"saved"),
                ("add", _) => None,
                _ => Some(b"old"),
            };
            assert_eq!(case.content().as_deref(), expected, "{label}");
            assert!(!case.journal().is_open(), "{label}");
            assert_no_tmp(&case.root());
            case.outside_is_untouched();
        }
    }
}

// A file that was written already is in the folder that is gone, and has the member's content there. It is
// the turn of another file, or the moment between the look at it and its being put back.
#[test]
fn a_written_file_whose_folder_is_gone_is_not_taken_for_the_users() {
    for vol in VOLS {
        for gone in [Gone::Sub, Gone::Link] {
            for late in [false, true] {
                let label = format!("{vol:?} {gone:?} {late}");
                let mut case = Case::new("mod");
                let (s, n) = write_src(&case.src, "z", b"new z");
                case.req.changes.push(mk_modify("z.txt", write_file(&case.root(), "z.txt", b"old z"), s, n));
                // The user saves the second file, so that the first one has to go back.
                let (z, take) = (case.root().join("z.txt"), case.take(gone));
                let done = AtomicBool::new(false);
                let mut hooks = vol.hooks();
                if late {
                    let ops = std::sync::atomic::AtomicU32::new(0);
                    hooks.before_move_aside = Some(Arc::new(move |k, _| {
                        if k == 1 {
                            fs::write(&z, b"saved").unwrap()
                        }
                    }));
                    // The third step is the first one's way back.
                    hooks.before_op = Some(Arc::new(move |_, _| {
                        if ops.fetch_add(1, Ordering::SeqCst) == 2 {
                            take()
                        }
                    }));
                } else {
                    hooks.before_move_aside = Some(Arc::new(move |k, _| {
                        if k == 1 && !done.swap(true, Ordering::SeqCst) {
                            fs::write(&z, b"saved").unwrap();
                            take();
                        }
                    }));
                }
                match writer(hooks).apply(&case.data, &case.req) {
                    Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["sub/a.txt"], "{label}"),
                    other => panic!("{label}: {other:?}"),
                }
                assert!(case.journal().ops[0].status != OpStatus::Kept, "{label}");
                case.outside_is_untouched();
                let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
                assert_eq!(told.not_restored, ["sub/a.txt"], "{label}");
                case.bring_back(gone);
                let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
                assert_eq!((told.restored, told.kept_user), (vec!["sub/a.txt".to_string()], vec!["z.txt".to_string()]), "{label}");
                assert_eq!(case.content().unwrap(), b"old", "{label}");
                assert_eq!(fs::read(case.root().join("z.txt")).unwrap(), b"saved", "{label}");
                assert_no_tmp(&case.root());
            }
        }
    }
}

// The program stopped, and the folder is away when it starts again. A deletion the journal does not have
// yet is not taken for done either.
#[test]
fn a_recovery_waits_for_a_folder_that_is_away() {
    for vol in VOLS {
        for gone in GONE {
            for (kind, point) in [
                ("mod", CrashPoint::AfterMovedAside(0)),
                ("mod", CrashPoint::AfterPlaced(0)),
                ("mod", CrashPoint::BeforeFinish),
                ("del", CrashPoint::AfterMovedAside(0)),
                ("add", CrashPoint::AfterPlaced(0)),
            ] {
                let label = format!("{vol:?} {gone:?} {kind} {point:?}");
                let case = Case::new(kind);
                writer(TestHooks { crash: Some(point), ..vol.hooks() }).apply(&case.data, &case.req).unwrap_err();
                case.take(gone)();
                case.stays_open(vol, &label);
                case.bring_back(gone);
                writer(vol.hooks()).recover(&case.data).unwrap();
                // `stays_open` asked for it to be taken back, which it is from then on, if the folder itself was there.
                let went_on = case.journal().outcome.as_deref() == Some("forward");
                assert_eq!(went_on, gone == Gone::Root, "{label}");
                let (old, new) = (Some(b"old".to_vec()), Some(NEW.to_vec()));
                let expected = match (kind, went_on) {
                    ("mod", true) | ("add", true) => new,
                    ("mod" | "del", false) => old,
                    _ => None,
                };
                assert_eq!(case.content(), expected, "{label}");
                assert!(!case.journal().is_open(), "{label}");
                assert_no_tmp(&case.root());
            }
        }
    }
}

// The folder gives way between the look at the file and its being put back by a recovery.
#[test]
fn a_recovery_that_loses_the_folder_on_the_way_is_not_over() {
    for vol in VOLS {
        let case = Case::new("mod");
        writer(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..vol.hooks() }).apply(&case.data, &case.req).unwrap_err();
        let hooks = TestHooks { before_op: once(case.take(Gone::Link)), ..vol.hooks() };
        let told = writer(hooks).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
        assert!(told.not_restored == ["sub/a.txt"] && told.kept_user.is_empty(), "{vol:?}: {told:?}");
        case.stays_open(vol, &format!("{vol:?}"));
        case.bring_back(Gone::Link);
        assert_eq!(writer(vol.hooks()).recover(&case.data).unwrap().remove(0).restored, ["sub/a.txt"], "{vol:?}");
        assert_eq!(case.content().unwrap(), b"old");
        assert_no_tmp(&case.root());
    }
}

// The way out when the folder never comes back: one with its name. The user's file is made anew there
// from the backup, and that is said.
#[test]
fn a_folder_made_anew_ends_it_with_the_backup() {
    for vol in VOLS {
        // Made while the write-back runs, or afterwards.
        for at_once in [true, false] {
            let label = format!("{vol:?} {at_once}");
            let case = Case::new("mod");
            let (take, sub) = (case.take(Gone::Sub), case.root().join("sub"));
            let hook = once(move || {
                take();
                if at_once {
                    fs::create_dir(&sub).unwrap();
                }
            });
            match writer(TestHooks { before_place: hook, ..vol.hooks() }).apply(&case.data, &case.req) {
                Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["sub/a.txt"], "{label}"),
                other => panic!("{label}: {other:?}"),
            }
            if !at_once {
                case.stays_open(vol, &label);
                fs::create_dir(case.root().join("sub")).unwrap();
            }
            let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
            assert!(told.from_backup == ["sub/a.txt"] && told.kept_user.is_empty() && told.not_restored.is_empty(), "{label}: {told:?}");
            assert_eq!(case.content().unwrap(), b"old", "{label}");
            assert_no_tmp(&case.root());
        }
    }
}

// What the user deletes themself is not waited for: a file before its turn came, with its folder or
// without, and a folder that a deletion or the write-back itself had emptied or made.
#[test]
fn what_the_user_deleted_keeps_nothing_open() {
    for vol in VOLS {
        let case = Case::new("mod");
        let users = case.root().join("sub/a.txt");
        let hooks = TestHooks { before_move_aside: once(move || fs::remove_file(&users).unwrap()), ..vol.hooks() };
        writer(hooks).apply(&case.data, &case.req).unwrap_err();
        let journal = case.journal();
        assert_eq!((journal.state, journal.ops[0].status), (JournalState::RolledBack, OpStatus::Kept), "{vol:?}");
        assert_eq!(case.content(), None);

        let ended = |case: &Case, point: CrashPoint, wanted: bool| {
            writer(TestHooks { crash: Some(point), ..vol.hooks() }).apply(&case.data, &case.req).unwrap_err();
            fs::remove_dir_all(case.root().join("sub")).unwrap();
            let (_, told) = writer(vol.hooks()).recover_each(&case.data, |_| wanted).unwrap().remove(0);
            let told = told.unwrap();
            assert!(told.not_restored.is_empty() && !case.journal().is_open(), "{vol:?} {point:?}: {told:?}");
            told
        };
        assert_eq!(ended(&Case::new("mod"), CrashPoint::AfterJournal, true).kept_user, ["sub/a.txt"], "{vol:?}");
        assert!(ended(&Case::new("del"), CrashPoint::BeforeFinish, true).forward, "{vol:?}");
        let mut case = Case::new("add");
        fs::remove_dir_all(case.root().join("sub")).unwrap();
        case.req.new_dirs = ["sub".to_string()].into();
        assert!(!ended(&case, CrashPoint::AfterPlaced(0), false).forward, "{vol:?}");
    }
}

// The folder gives way to a link before anything was done in it: not even a temporary file or a new folder
// of ours is made where the link leads.
#[test]
fn nothing_is_made_where_a_link_leads() {
    for vol in VOLS {
        for kind in ["mod", "add", "dir"] {
            let label = format!("{vol:?} {kind}");
            let mut case = Case::new(if kind == "mod" { "mod" } else { "add" });
            if kind == "dir" {
                case.req.changes[0].path = "sub/new/a.txt".into();
                case.req.new_dirs = ["sub/new".to_string()].into();
            }
            let (s, n) = write_src(&case.src, "z", b"new z");
            case.req.changes.insert(0, mk_modify("z.txt", write_file(&case.root(), "z.txt", b"old z"), s, n));
            // Stopped as soon as the second file has a folder made for it or something put beside it, which
            // must not come: a rollback would take it away again.
            let point = if kind == "dir" { CrashPoint::AfterDirRecorded } else { CrashPoint::AfterStaged(1) };
            let hooks = TestHooks { crash: Some(point), before_verify: once(case.take(Gone::Link)), ..vol.hooks() };
            let out = writer(hooks).apply(&case.data, &case.req);
            assert!(matches!(out, Ok(Outcome::Conflicts(_))), "{label}: {out:?}");
            case.outside_is_untouched();
            assert_eq!(fs::read(case.root().join("z.txt")).unwrap(), b"old z", "{label}");
        }
        // The whole folder: it is not where it was when the write-back began.
        let (root, other, data) = (test_dir("r7-root"), test_dir("r7-other"), test_dir("r7-jdir"));
        let case = Case::new("add");
        writer(TestHooks { crash: Some(CrashPoint::AfterJournal), ..vol.hooks() }).apply(&case.data, &case.req).unwrap_err();
        let mut journal = case.journal();
        journal.root = root.to_path_buf();
        journal.planned_dirs = vec!["sub".into()];
        let real_root = crate::orchestrator::git_run::realpath(&other).unwrap();
        let mut ctx = JournalCtx { jdir: &data, real_root: &real_root, journal: &mut journal };
        writer(vol.hooks()).ensure_planned_parents(&mut ctx, "sub/a.txt").unwrap();
        assert!(ctx.journal.created_dirs.is_empty() && fs::read_dir(&root).unwrap().next().is_none(), "{vol:?}");
    }
}

// The power goes while the user's own file, saved at the last moment, gets its name again, and the
// journal has that already: on a volume without hard links it can be lost then like any other.
#[test]
fn a_file_lost_while_it_was_put_back_comes_back_from_the_backup() {
    let case = Case::new("mod");
    let users = case.root().join("sub/a.txt");
    let hooks = TestHooks {
        before_move_aside: once(move || fs::write(&users, b"saved").unwrap()),
        crash: Some(CrashPoint::BeforePutBack(0)),
        ..Vol::NoLinks.hooks()
    };
    writer(hooks).apply(&case.data, &case.req).unwrap_err();
    let op = case.journal().ops.remove(0);
    assert_eq!((op.phase, op.mark), (Phase::M5, None), "this is about what the phase alone says");
    let old = case.root().join("sub").join(&op.old);
    assert_eq!(fs::read(&old).unwrap(), b"saved");
    assert_eq!(case.content(), None);
    fs::remove_file(old).unwrap();
    let told = writer(Vol::NoLinks.hooks()).recover(&case.data).unwrap().remove(0);
    assert!(told.from_backup == ["sub/a.txt"] && told.kept_user.is_empty() && told.lost.is_empty(), "{told:?}");
    assert_eq!(case.content().unwrap(), b"old");
    assert!(!case.journal().is_open());
    assert_no_tmp(&case.root());
}

// Another folder with the same name is there already when the write-back has just moved the user's file
// aside, or is about to put it back: the file is only away with its folder, so nothing is made in its place.
#[test]
fn a_file_that_went_with_its_folder_is_waited_for_right_after() {
    for vol in VOLS {
        for (when, phase) in [("place", Phase::M2), ("verify", Phase::M3), ("revert", Phase::M5)] {
            let label = format!("{vol:?} {when}");
            let case = Case::new("mod");
            let (take, sub) = (case.take(Gone::Sub), case.root().join("sub"));
            let mut hooks = vol.hooks();
            if when == "revert" {
                let users = case.root().join("sub/a.txt");
                hooks.before_move_aside = once(move || fs::write(&users, b"saved").unwrap());
            }
            // First the new file gets its place, then the one that the user saved meanwhile.
            let (calls, at) = (std::sync::atomic::AtomicU32::new(0), u32::from(when == "revert"));
            let swap: Option<PathHook> = Some(Arc::new(move |_, _| {
                if calls.fetch_add(1, Ordering::SeqCst) == at {
                    take();
                    fs::create_dir(&sub).unwrap();
                }
            }));
            *(if when == "verify" { &mut hooks.before_verify } else { &mut hooks.before_place }) = swap;
            match writer(hooks).apply(&case.data, &case.req) {
                Err(WritebackError::Unfinished { not_restored, .. }) => assert_eq!(not_restored, ["sub/a.txt"], "{label}"),
                other => panic!("{label}: {other:?}"),
            }
            let op = case.journal().ops.remove(0);
            assert_eq!(op.phase, phase, "{label}");
            assert_eq!(case.content(), None, "{label}: made in another folder");
            fs::remove_dir(case.root().join("sub")).unwrap();
            case.bring_back(Gone::Sub);
            let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
            assert!(told.from_backup.is_empty() && told.not_restored.is_empty(), "{label}: {told:?}");
            let expected: &[u8] = if when == "revert" { b"saved" } else { b"old" };
            assert_eq!(case.content().unwrap(), expected, "{label}");
            assert_no_tmp(&case.root());
        }
    }
}

// The stick is pulled out during the recovery itself, at the look that decides or at the very end: nothing
// is decided and nothing closed, and with it back all of it goes on.
#[test]
fn a_recovery_with_the_stick_pulled_out_decides_nothing() {
    for (kind, at_the_end) in [("mod", false), ("del", true)] {
        let vol = Vol::NoLinks;
        let case = Case::new(kind);
        writer(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..vol.hooks() }).apply(&case.data, &case.req).unwrap_err();
        let (take, mut hooks) = (case.take(Gone::Root), vol.hooks());
        if at_the_end {
            let done = AtomicBool::new(false);
            hooks.fail_sync_dir = Some(Arc::new(move |_| {
                if !done.swap(true, Ordering::SeqCst) {
                    take();
                }
                None
            }));
        } else {
            hooks.before_look = once(take);
        }
        let (_, told) = writer(hooks).recover_each(&case.data, |_| true).unwrap().remove(0);
        assert!(matches!(&told, Err(WritebackError::Elsewhere(half)) if half == &["sub/a.txt"]), "{kind}: {told:?}");
        assert_eq!(case.journal().state, JournalState::Prepared, "{kind}");
        case.bring_back(Gone::Root);
        assert!(writer(vol.hooks()).recover(&case.data).unwrap().remove(0).forward, "{kind}");
        assert_eq!(case.content(), (kind == "mod").then(|| NEW.to_vec()), "{kind}");
    }
}
