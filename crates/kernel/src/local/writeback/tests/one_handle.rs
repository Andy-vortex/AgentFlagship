//! LW1: between the last look at a file and its removal nobody else can write in it. What is looked at, copied
//! and removed is one open file that others can only read (`contain::volume::hold`), so what a program writes
//! either lands before the look, and the file is theirs, or nothing is removed at all. Windows only: no other
//! system offers that.
use super::*;
use crate::local::journal::{self, JournalState};
use crate::util::{TestDir, test_dir};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

const OLD: &[u8] = b"old\n";
const NEW: &[u8] = b"new content\n";
const VOLS: [Vol; 2] = [Vol::Links, Vol::NoLinks];

struct Case {
    root: TestDir,
    data: TestDir,
    _src: TestDir,
    req: Request,
    rel: String,
}

impl Case {
    /// `rel` goes from [`OLD`] to [`NEW`], or is deleted.
    fn at(rel: &str, delete: bool) -> Case {
        let (root, data, src) = (test_dir("lw1-r"), test_dir("lw1-d"), test_dir("lw1-s"));
        let old = write_file(&root, rel, OLD);
        let change = if delete {
            mk_delete(rel, old)
        } else {
            let (s, n) = write_src(&src, "s", NEW);
            mk_modify(rel, old, s, n)
        };
        let req = mk_req("lw1", &root, vec![change]);
        Case { root, data, _src: src, req, rel: rel.to_string() }
    }

    fn new(delete: bool) -> Case {
        Case::at("a.txt", delete)
    }

    /// There is no file yet, and [`NEW`] is added.
    fn becomes_added(&mut self) {
        fs::remove_file(self.target()).unwrap();
        let change = &mut self.req.changes[0];
        (change.kind, change.old_hash, change.old_mode) = (OpKind::Add, None, None);
    }

    fn target(&self) -> PathBuf {
        self.root.join(&self.rel)
    }

    fn content(&self) -> Option<Vec<u8>> {
        fs::read(self.target()).ok()
    }

    fn apply(&self, hooks: TestHooks) -> Result<Outcome, WritebackError> {
        writer(hooks).apply(&self.data, &self.req)
    }

    fn state(&self) -> JournalState {
        journal::read(&self.data.join("lw1")).unwrap().state
    }

    fn rescued(&self) -> Vec<Vec<u8>> {
        let dir = self.data.join("lw1/rescued");
        fs::read_dir(dir).map(|rd| rd.map(|e| fs::read(e.unwrap().path()).unwrap()).collect()).unwrap_or_default()
    }

    /// Nothing but the user's file is in the folder, with this content.
    fn holds_only(&self, expected: &[u8], context: &str) {
        assert_eq!(self.content().as_deref(), Some(expected), "{context}");
        assert_no_tmp(&self.root);
    }
}

fn busy(rel: &str) -> Outcome {
    Outcome::Busy { busy: vec![rel.into()], not_restored: vec![] }
}

fn changed(rel: &str) -> Outcome {
    Outcome::Conflicts(vec![Conflict { path: rel.into(), reason: ConflictReason::ChangedBeforeRename }])
}

/// A program that has a file open to write at its end, and leaves everything else to the others.
type Program = Arc<Mutex<Option<File>>>;

fn open_to_write(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).share_mode(7).open(path)
}

/// Opens the file at the path of the hook, the first time.
fn opens(program: &Program) -> Option<PathHook> {
    let program = Arc::clone(program);
    Some(Arc::new(move |_, path| {
        let mut program = program.lock().unwrap();
        if program.is_none() {
            *program = Some(open_to_write(path).unwrap());
        }
    }))
}

fn writes(program: &Program, bytes: &[u8]) {
    program.lock().unwrap().as_mut().unwrap().write_all(bytes).unwrap();
}

fn is_old(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "old")
}

/// The window itself: the file has been looked at and goes next, and somebody opens it to write.
#[test]
fn nobody_gets_in_between_the_look_and_the_removal() {
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let case = Case::new(delete);
        let tries = Arc::new(Mutex::new(Vec::new()));
        let t = Arc::clone(&tries);
        let get_in: PathHook = Arc::new(move |_, path| {
            if is_old(path) {
                let written = open_to_write(path).and_then(|mut file| file.write_all(b"late\n"));
                t.lock().unwrap().push(written.map_err(|e| e.raw_os_error()));
            }
        });
        let out = case.apply(TestHooks { before_remove: Some(get_in), ..vol.hooks() }).unwrap();
        assert_eq!(*tries.lock().unwrap(), [Err(Some(32))], "{vol:?} {delete}: written into a file that then went");
        assert!(matches!(out, Outcome::Applied(_)), "{vol:?} {delete}: {out:?}");
        assert_eq!(case.content().as_deref(), (!delete).then_some(NEW));
        assert_no_tmp(&case.root);
    }
}

/// A program that opened the file at the last moment before it was moved aside, and writes in it later: before the
/// look (a conflict), at the moment of the removal, or after all is over (both times it only has it open). Whatever
/// it has written is in the user's file in the end.
#[test]
fn what_a_program_with_the_file_open_writes_is_never_lost() {
    for vol in VOLS {
        for (delete, when) in [(false, "look"), (false, "removal"), (false, "after"), (true, "look"), (true, "removal"), (true, "after")] {
            let context = format!("{vol:?} delete: {delete}, {when}");
            let case = Case::new(delete);
            let program = Program::default();
            let mut hooks = TestHooks { before_move_aside: opens(&program), ..vol.hooks() };
            let written = Arc::new(Mutex::new(OLD.to_vec()));
            let (p, w) = (Arc::clone(&program), Arc::clone(&written));
            let late: PathHook = Arc::new(move |_, path| {
                if is_old(path) {
                    writes(&p, b"late\n");
                    w.lock().unwrap().extend(b"late\n");
                }
            });
            match when {
                "look" => hooks.before_verify = Some(late),
                "removal" => hooks.before_remove = Some(late),
                _ => {}
            }
            let out = case.apply(hooks).unwrap();
            assert_eq!(out, if when == "look" { changed("a.txt") } else { busy("a.txt") }, "{context}");
            case.holds_only(&written.lock().unwrap(), &context);
            assert_eq!(case.state(), JournalState::RolledBack, "{context}");
            // It is the very file again: the program goes on writing in it.
            writes(&program, b"more\n");
            written.lock().unwrap().extend(b"more\n");
            case.holds_only(&written.lock().unwrap(), &context);
        }
    }
}

/// One that is open for writing from the start is not even moved aside for a moment.
#[test]
fn a_file_open_for_writing_is_left_alone() {
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let case = Case::new(delete);
        let program = open_to_write(&case.target()).unwrap();
        let moved = Arc::new(Mutex::new(false));
        let m = Arc::clone(&moved);
        let hooks = TestHooks { before_move_aside: Some(Arc::new(move |_, _| *m.lock().unwrap() = true)), ..vol.hooks() };
        assert_eq!(case.apply(hooks).unwrap(), busy("a.txt"), "{vol:?} {delete}");
        assert!(!*moved.lock().unwrap(), "{vol:?} {delete}");
        case.holds_only(OLD, "open");
        assert!(!case.data.join("lw1").exists(), "{vol:?} {delete}: there is nothing to keep a journal of");
        drop(program);
        assert!(matches!(case.apply(vol.hooks()).unwrap(), Outcome::Applied(_)), "{vol:?} {delete}");
    }
}

/// Opened after all files were tried, right before its turn: still not moved aside, and what was written before it is
/// taken back.
#[test]
fn a_file_that_is_opened_after_all_were_tried_is_left_alone() {
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let context = format!("{vol:?} {delete}");
        let mut case = Case::new(delete);
        let first = add_file(&mut case, "0.txt");
        let (program, target, moved) = (Program::default(), case.target(), Arc::new(Mutex::new(Vec::new())));
        let (p, m) = (Arc::clone(&program), Arc::clone(&moved));
        let hooks = TestHooks {
            before_op: Some(Arc::new(move |k, _| {
                if k == 1 {
                    *p.lock().unwrap() = Some(open_to_write(&target).unwrap());
                }
            })),
            before_move_aside: Some(Arc::new(move |k, _| m.lock().unwrap().push(k))),
            ..vol.hooks()
        };
        assert_eq!(case.apply(hooks).unwrap(), busy("a.txt"), "{context}");
        // The first one twice: written, and taken back.
        assert_eq!(*moved.lock().unwrap(), [0, 0], "{context}");
        assert_eq!((case.content().unwrap(), fs::read(first).unwrap()), (OLD.to_vec(), OLD.to_vec()), "{context}");
        assert_eq!(case.state(), JournalState::RolledBack, "{context}");
        assert_no_tmp(&case.root);
    }
}

/// `rel` goes from [`OLD`] to [`NEW`] as well, before the file of the case.
fn add_file(case: &mut Case, rel: &str) -> PathBuf {
    let old = write_file(&case.root, rel, OLD);
    let (s, n) = write_src(&case._src, rel, NEW);
    case.req.changes.insert(0, mk_modify(rel, old, s, n));
    case.root.join(rel)
}

/// Everything there is of a file but its content: another stream of it, and when it was made and changed.
fn marks(path: &Path) -> (Vec<u8>, std::time::SystemTime, std::time::SystemTime) {
    let meta = fs::metadata(path).unwrap();
    let stream = PathBuf::from(format!("{}:note", path.display()));
    (fs::read(stream).unwrap(), meta.created().unwrap(), meta.modified().unwrap())
}

/// The last of several files is in use, or not the user's to replace: none is touched, not even to be put back
/// from its backup a moment later, and all that are in the way are named.
#[test]
fn with_one_file_not_to_be_had_none_is_touched() {
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        for way in ["written", "not shared", "both", "no right"] {
            let context = format!("{vol:?} delete: {delete}, {way}");
            let mut case = Case::at("sub/z.txt", delete);
            let paths = ["1.txt", "2.txt"].map(|rel| add_file(&mut case, rel));
            for path in &paths {
                fs::write(format!("{}:note", path.display()), "stream").unwrap();
            }
            let before = paths.clone().map(|path| marks(&path));
            // Lets others read and write, but not rename.
            let keep = |path: &Path| OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap();
            let (mut open, mut rights, mut named) = (Vec::new(), None, vec!["sub/z.txt"]);
            match way {
                "written" => open.push(open_to_write(&case.target()).unwrap()),
                "not shared" => open.push(keep(&case.target())),
                "both" => {
                    open.extend([open_to_write(&case.target()).unwrap(), keep(&paths[1])]);
                    named = vec!["2.txt", "sub/z.txt"];
                }
                _ => rights = Some(crate::util::NoRight::to_replace(&case.target())),
            }
            let touched = Arc::new(Mutex::new(Vec::new()));
            let t = Arc::clone(&touched);
            let hooks = TestHooks { before_op: Some(Arc::new(move |k, _| t.lock().unwrap().push(k))), ..vol.hooks() };
            let Outcome::Busy { mut busy, not_restored } = case.apply(hooks).unwrap() else { panic!("{context}") };
            busy.sort();
            assert_eq!((busy, not_restored.len()), (named.iter().map(ToString::to_string).collect(), 0), "{context}");
            assert!(touched.lock().unwrap().is_empty() && !case.data.join("lw1").exists(), "{context}");
            assert_eq!(paths.clone().map(|path| marks(&path)), before, "{context}");
            case.holds_only(OLD, &context);
            drop((open, rights));
            assert!(matches!(case.apply(vol.hooks()).unwrap(), Outcome::Applied(_)), "{context}");
            assert_eq!(case.content().as_deref(), (!delete).then_some(NEW), "{context}");
        }
    }
}

/// Three written files, stopped before the end, and nobody wants them any more. Whichever of them is open, the
/// others are taken back at once, and that one is told, again and again until it is closed.
#[test]
fn a_recovery_takes_the_others_back_when_one_is_open() {
    let points = [CrashPoint::BeforeFinish, CrashPoint::AfterPlaced(2), CrashPoint::AfterMovedAside(2), CrashPoint::AfterStaged(2)];
    for (vol, point) in VOLS.into_iter().flat_map(|vol| points.map(|point| (vol, point))) {
        for which in ["0.txt", "1.txt", "a.txt"] {
            let context = format!("{vol:?} {point:?} {which} open");
            let mut case = Case::new(false);
            add_file(&mut case, "1.txt");
            add_file(&mut case, "0.txt");
            assert!(case.apply(TestHooks { crash: Some(point), ..vol.hooks() }).is_err());
            let mut path = case.root.join(which);
            if point == CrashPoint::AfterStaged(2) && which == "a.txt" {
                // Not written yet: what waits beside it.
                path = case.root.join(&journal::read(&case.data.join("lw1")).unwrap().ops[2].tmp);
            }
            if !path.exists() {
                continue;
            }
            let program = open_to_write(&path).unwrap();
            let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
            assert_eq!(told.not_restored, [which], "{context}");
            for name in ["0.txt", "1.txt", "a.txt"].into_iter().filter(|name| *name != which) {
                assert_eq!(fs::read(case.root.join(name)).unwrap(), OLD, "{context}: {name}");
            }
            assert!([OLD, NEW].contains(&&fs::read(&path).unwrap()[..]), "{context}");
            assert_eq!(case.state(), JournalState::RollingBack, "{context}");
            let again = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
            assert_eq!(again.not_restored, [which], "{context}, the second time");
            drop(program);
            let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
            assert!(told.not_restored.is_empty(), "{context}: {told:?}");
            for name in ["0.txt", "1.txt", "a.txt"] {
                assert_eq!(fs::read(case.root.join(name)).unwrap(), OLD, "{context}: {name}");
            }
            assert_no_tmp(&case.root);
        }
    }
}

/// The user has no right to replace one of them, and no program has it open: as above.
#[test]
fn a_recovery_takes_the_others_back_when_one_may_not_be_replaced() {
    let points = [CrashPoint::BeforeFinish, CrashPoint::AfterPlaced(2), CrashPoint::AfterMovedAside(2)];
    for (vol, point) in VOLS.into_iter().flat_map(|vol| points.map(|point| (vol, point))) {
        let context = format!("{vol:?} {point:?}");
        let mut case = Case::at("sub/z.txt", false);
        let others = ["1.txt", "0.txt"].map(|rel| add_file(&mut case, rel));
        assert!(case.apply(TestHooks { crash: Some(point), ..vol.hooks() }).is_err());
        let op = journal::read(&case.data.join("lw1")).unwrap().ops.remove(2);
        // What has the user's file in it now, or the member's.
        let path = if point == CrashPoint::AfterMovedAside(2) { case.target().with_file_name(&op.old) } else { case.target() };
        let rights = crate::util::NoRight::to_replace(&path);
        for time in 1..=2 {
            let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
            assert_eq!((told.not_restored, case.state()), (vec!["sub/z.txt".to_string()], JournalState::RollingBack), "{context} {time}");
            for other in &others {
                assert_eq!(fs::read(other).unwrap(), OLD, "{context} {time}");
            }
        }
        assert!([OLD, NEW].contains(&&fs::read(&path).unwrap()[..]), "{context}");
        drop(rights);
        let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
        assert!(told.not_restored.is_empty() && case.content().unwrap() == OLD, "{context}: {told:?}");
        assert_no_tmp(&case.root);
    }
}

/// It is the backup that cannot be read, in the folder of the journal: that file stays as it is and is told, and the
/// other one is taken back.
#[test]
fn a_backup_that_is_open_keeps_only_its_own_file() {
    for vol in VOLS {
        let mut case = Case::new(false);
        let other = add_file(&mut case, "0.txt");
        assert!(case.apply(TestHooks { crash: Some(CrashPoint::BeforeFinish), ..vol.hooks() }).is_err());
        let backup = OpenOptions::new().read(true).share_mode(0).open(case.data.join("lw1/pre/1")).unwrap();
        let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
        assert_eq!((told.not_restored, case.state()), (vec!["a.txt".to_string()], JournalState::RollingBack), "{vol:?}");
        assert_eq!((case.content().unwrap(), fs::read(other).unwrap()), (NEW.to_vec(), OLD.to_vec()), "{vol:?}");
        assert_no_tmp(&case.root);
        drop(backup);
        let told = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0).1.unwrap();
        assert!(told.not_restored.is_empty(), "{vol:?}: {told:?}");
        case.holds_only(OLD, "taken back");
    }
}

/// The write-back is carried on, and the second name of a new file cannot go: that file is told, and the one before
/// it is taken back at once.
#[test]
fn a_recovery_that_goes_on_stops_for_the_file_that_is_in_the_way_only() {
    let mut case = Case::new(false);
    case.becomes_added();
    let first = add_file(&mut case, "0.txt");
    assert!(case.apply(TestHooks { crash: Some(CrashPoint::AfterStaged(1)), ..Default::default() }).is_err());
    let target = case.target();
    let in_use: FailAttemptHook = Arc::new(move |k, _| (k == 1 && target.exists()).then(|| io::Error::from_raw_os_error(32)));
    let hooks = TestHooks { fail_attempt: Some(in_use), ..Default::default() };
    let told = writer(hooks).recover(&case.data).unwrap().remove(0);
    assert_eq!((told.forward, &told.not_restored[..]), (false, &["a.txt".to_string()][..]), "{told:?}");
    assert_eq!((fs::read(&first).unwrap(), case.content().unwrap()), (OLD.to_vec(), NEW.to_vec()));
    let told = plain_writer().recover(&case.data).unwrap().remove(0);
    assert!(told.not_restored.is_empty() && fs::read(first).unwrap() == OLD && !case.target().exists(), "{told:?}");
    assert_no_tmp(&case.root);
}

/// Programs that only read are in nobody's way.
#[test]
fn a_file_that_others_only_read_is_written() {
    // Whether they let others write or not; all of them have to let the file be renamed.
    for share in [1 | 4, 1 | 2 | 4] {
        for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
            let case = Case::new(delete);
            let reader = OpenOptions::new().read(true).share_mode(share).open(case.target()).unwrap();
            let out = case.apply(vol.hooks()).unwrap();
            assert!(matches!(out, Outcome::Applied(_)), "{vol:?} {delete} {share}: {out:?}");
            assert_eq!(case.content().as_deref(), (!delete).then_some(NEW));
            assert_no_tmp(&case.root);
            drop(reader);
        }
    }
}

fn set_read_only(path: &Path, on: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(on);
    fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn a_read_only_file_is_not_written_and_one_that_becomes_it_is_no_trap() {
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let case = Case::new(delete);
        set_read_only(&case.target(), true);
        let refused = Outcome::Conflicts(vec![Conflict { path: "a.txt".into(), reason: ConflictReason::ReadOnly }]);
        assert_eq!(case.apply(vol.hooks()).unwrap(), refused);
        case.holds_only(OLD, "read-only");
        assert!(fs::metadata(case.target()).unwrap().permissions().readonly());
        set_read_only(&case.target(), false);

        // Marked right before its turn, with something new in it: it is there again, and still marked.
        let save: PathHook = Arc::new(|_, path| {
            fs::write(path, b"saved").unwrap();
            set_read_only(path, true);
        });
        let out = case.apply(TestHooks { before_move_aside: Some(save), ..vol.hooks() }).unwrap();
        assert_eq!(out, changed("a.txt"), "{vol:?} {delete}");
        case.holds_only(b"saved", "saved and read-only");
        assert!(fs::metadata(case.target()).unwrap().permissions().readonly());
        set_read_only(&case.target(), false);

        // Marked, but as it was: written, as `remove_file` did, and nothing stays behind.
        let case = Case::new(delete);
        let mark: PathHook = Arc::new(|_, path| set_read_only(path, true));
        let out = case.apply(TestHooks { before_move_aside: Some(mark), ..vol.hooks() }).unwrap();
        assert!(matches!(out, Outcome::Applied(_)), "{vol:?} {delete}: {out:?}");
        assert_eq!(case.content().as_deref(), (!delete).then_some(NEW));
        assert_no_tmp(&case.root);
    }
}

/// More than 260 characters: written, and as careful.
#[test]
fn a_file_with_a_long_path_is_held_too() {
    let rel = format!("{}长 é.txt", format!("{}/", "d".repeat(60)).repeat(5));
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let case = Case::at(&rel, delete);
        assert!(case.target().as_os_str().len() > 300);
        let program = Program::default();
        let hooks = TestHooks { before_move_aside: opens(&program), ..vol.hooks() };
        assert_eq!(case.apply(hooks).unwrap(), busy(&rel), "{vol:?} {delete}");
        case.holds_only(OLD, "long");
        *program.lock().unwrap() = None;
        fs::remove_dir_all(case.data.join("lw1")).unwrap();
        assert!(matches!(case.apply(vol.hooks()).unwrap(), Outcome::Applied(_)), "{vol:?} {delete}");
        assert_eq!(case.content().as_deref(), (!delete).then_some(NEW));
    }
}

/// The user's folder has the file under a name that differs in upper and lower case only: it is that file, there
/// is never a second one, and while somebody has it open its name stays as it is spelled.
#[test]
fn a_name_in_another_case_is_the_same_file() {
    let names = |case: &Case| -> Vec<String> {
        fs::read_dir(&*case.root).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
    };
    for (vol, delete) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let case = Case::at("readme.txt", delete);
        fs::rename(case.root.join("readme.txt"), case.root.join("ReadMe.TXT")).unwrap();
        let program = open_to_write(&case.root.join("README.txt")).unwrap();
        assert_eq!(case.apply(vol.hooks()).unwrap(), busy("readme.txt"), "{vol:?} {delete}");
        assert_eq!(names(&case), ["ReadMe.TXT"]);
        case.holds_only(OLD, "case");
        drop(program);

        let save: PathHook = Arc::new(|_, path| fs::write(path.with_file_name("README.TXT"), b"saved").unwrap());
        assert_eq!(case.apply(TestHooks { before_move_aside: Some(save), ..vol.hooks() }).unwrap(), changed("readme.txt"));
        assert_eq!(names(&case).len(), 1, "{:?}", names(&case));
        case.holds_only(b"saved", "case");
    }
}

/// The app was stopped with the new content in place and the old file still beside it, in which a program goes on
/// writing: that one gets its name back.
#[test]
fn a_recovery_does_not_remove_an_old_file_that_is_open() {
    for vol in VOLS {
        for open in [false, true] {
            let case = Case::new(false);
            let program = Program::default();
            let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(0)), before_move_aside: opens(&program), ..vol.hooks() };
            assert!(matches!(case.apply(hooks), Err(WritebackError::InjectedCrash(_))));
            assert_eq!(case.content().unwrap(), NEW);
            if !open {
                *program.lock().unwrap() = None;
            }
            let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
            assert_eq!((told.forward, told.not_restored.len(), told.kept_user.len()), (!open, 0, 0), "{vol:?}: {told:?}");
            if open {
                assert_eq!(told.restored, ["a.txt"], "{vol:?}");
                writes(&program, b"late\n");
                case.holds_only(b"old\nlate\n", "recovered");
            } else {
                case.holds_only(NEW, "recovered");
            }
        }
    }
}

/// The user saved at the last moment, and somebody opened the member's version in the short time it had the name:
/// the user's file is there at once, and ours stays beside it, on record, until it can go. What was written in it
/// meanwhile is kept.
#[test]
fn a_file_of_ours_that_is_open_does_not_keep_the_users_from_its_name() {
    for vol in VOLS {
        for written in [false, true] {
            let context = format!("{vol:?} written: {written}");
            let case = Case::new(false);
            let program = Program::default();
            let hooks = TestHooks {
                before_move_aside: Some(Arc::new(|_, path| fs::write(path, b"saved").unwrap())),
                before_revert_move: opens(&program),
                ..vol.hooks()
            };
            assert_eq!(not_restored(case.apply(hooks).unwrap_err(), &context), ["a.txt"], "{context}");
            assert_eq!(case.content().unwrap(), b"saved", "{context}");
            assert_eq!(case.state(), JournalState::RollingBack, "{context}");
            // Asked again with nothing changed: the same file is told.
            let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
            assert_eq!((told.not_restored, case.state()), (vec!["a.txt".to_string()], JournalState::RollingBack), "{context}");
            if written {
                writes(&program, b"late\n");
            }
            *program.lock().unwrap() = None;
            let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
            assert_eq!((told.kept_user, told.not_restored), (vec!["a.txt".to_string()], vec![]), "{context}");
            case.holds_only(b"saved", &context);
            assert_eq!(case.rescued().contains(&b"new content\nlate\n".to_vec()), written, "{context}");
        }
    }
}

/// As above, while a write-back that was cut off is taken back.
#[test]
fn a_recovery_puts_the_users_file_back_first() {
    for vol in VOLS {
        let case = Case::new(false);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterPlaced(0)), ..vol.hooks() };
        assert!(matches!(case.apply(hooks), Err(WritebackError::InjectedCrash(_))));
        let mut program = open_to_write(&case.target()).unwrap();
        let (_, told) = writer(vol.hooks()).recover_each(&case.data, |_| false).unwrap().remove(0);
        assert_eq!(told.unwrap().not_restored, ["a.txt"], "{vol:?}");
        assert_eq!(case.content().unwrap(), OLD, "{vol:?}");
        assert_eq!(case.state(), JournalState::RollingBack, "{vol:?}");
        program.write_all(b"late\n").unwrap();
        drop(program);
        let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
        assert!(told.not_restored.is_empty(), "{vol:?}: {told:?}");
        case.holds_only(OLD, "taken back");
        assert!(case.rescued().contains(&b"new content\nlate\n".to_vec()), "{vol:?}");
    }
}

/// The user saved, and made another file under the name as well: the one that was moved aside is copied and goes,
/// and nobody writes in it between the two.
#[test]
fn a_copy_that_is_kept_is_all_there_was() {
    for vol in VOLS {
        let case = Case::new(false);
        let tries = Arc::new(Mutex::new(Vec::new()));
        let t = Arc::clone(&tries);
        let hooks = TestHooks {
            before_move_aside: Some(Arc::new(|_, path| fs::write(path, b"saved").unwrap())),
            before_place: Some(Arc::new(|_, path| fs::write(path, b"another").unwrap())),
            before_remove: Some(Arc::new(move |_, path| {
                if is_old(path) {
                    t.lock().unwrap().push(open_to_write(path).and_then(|mut file| file.write_all(b"late\n")).is_ok());
                }
            })),
            ..vol.hooks()
        };
        assert_eq!(case.apply(hooks).unwrap(), changed("a.txt"), "{vol:?}");
        case.holds_only(b"another", "another");
        assert_eq!(*tries.lock().unwrap(), [false], "{vol:?}");
        assert_eq!(case.rescued(), [b"saved".to_vec()], "{vol:?}");
    }
}

/// `a.txt` is written (or added), the deletion of `b.txt` gives way to the user, and before `a.txt` is moved aside
/// to be taken back `then` happens.
fn gives_way(case: &mut Case, add: bool, hooks: TestHooks, late: bool, then: impl Fn(&Path) + Send + Sync + 'static) -> WritebackError {
    if add {
        case.becomes_added();
    }
    let b = write_file(&case.root, "b.txt", b"old b");
    case.req.changes.push(mk_delete("b.txt", b));
    let (a, gave_way) = (case.target(), Mutex::new(false));
    let before: PathHook = Arc::new(move |k, path| {
        let mut gave_way = gave_way.lock().unwrap();
        if k == 1 {
            fs::write(path, b"saved b").unwrap();
            *gave_way = true;
        }
        // `late`: its content has been looked at already.
        if *gave_way && k == usize::from(!late) {
            then(&a);
        }
    });
    case.apply(TestHooks { before_move_aside: Some(before), ..hooks }).unwrap_err()
}

fn not_restored(error: WritebackError, context: &str) -> Vec<String> {
    match error {
        WritebackError::Unfinished { not_restored, .. } => not_restored,
        other => panic!("{context}: {other:?}"),
    }
}

/// A written file that is open, or is opened right before it is moved aside again, stays as it is, and that is told.
/// When it is closed it is taken back, unless somebody wrote in it.
#[test]
fn a_written_file_that_is_open_is_not_taken_back_yet() {
    for case in 0..16 {
        let vol = VOLS[case & 1];
        let (late, written, add) = (case & 2 != 0, case & 4 != 0, case & 8 != 0);
        let context = format!("{vol:?} late: {late}, written: {written}, add: {add}");
        let mut case = Case::new(false);
        let program = Program::default();
        let p = Arc::clone(&program);
        let open = move |a: &Path| *p.lock().unwrap() = Some(open_to_write(a).unwrap());
        assert_eq!(not_restored(gives_way(&mut case, add, vol.hooks(), late, open), &context), ["a.txt"], "{context}");
        case.holds_only(NEW, &context);
        // On record as not dealt with, whatever becomes of the folder until then.
        assert_eq!(half_written(&journal::read(&case.data.join("lw1")).unwrap()), ["a.txt"], "{context}");
        if written {
            writes(&program, b"late\n");
        }
        *program.lock().unwrap() = None;
        let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
        assert!(told.not_restored.is_empty() && !told.forward, "{context}: {told:?}");
        let expected = if written { Some(b"new content\nlate\n".as_slice()) } else { (!add).then_some(OLD) };
        assert_eq!(case.content().as_deref(), expected, "{context}");
        assert_no_tmp(&case.root);
        assert_eq!(fs::read(case.root.join("b.txt")).unwrap(), b"saved b");
    }
}

/// The user saves in a written file while it is taken back, and somebody opens the old content in the short time it
/// has the name: theirs is under the name at once.
#[test]
fn what_is_saved_while_all_is_taken_back_is_there_at_once() {
    for vol in VOLS {
        let context = format!("{vol:?}");
        let mut case = Case::new(false);
        let program = Program::default();
        let hooks = TestHooks { before_revert_move: opens(&program), ..vol.hooks() };
        let error = gives_way(&mut case, false, hooks, true, |a| fs::write(a, b"saved").unwrap());
        assert!(program.lock().unwrap().is_some());
        assert_eq!(not_restored(error, &context), ["a.txt"], "{context}");
        assert_eq!(case.content().as_deref(), Some(b"saved".as_slice()), "{context}");
        *program.lock().unwrap() = None;
        let told = writer(vol.hooks()).recover(&case.data).unwrap().remove(0);
        assert!(told.not_restored.is_empty(), "{context}: {told:?}");
        case.holds_only(b"saved", &context);
    }
}

/// Somebody opens the new file as soon as it has its name, while it still has a temporary one as well: that one
/// goes all the same, and what is written is in the file.
#[test]
fn a_new_file_can_be_opened_at_once() {
    for (vol, add) in VOLS.into_iter().flat_map(|vol| [(vol, false), (vol, true)]) {
        let mut case = Case::new(false);
        if add {
            case.becomes_added();
        }
        let (program, target) = (Program::default(), case.target());
        let p = Arc::clone(&program);
        let hooks = TestHooks {
            // Any name of ours that goes once the target is there.
            before_remove: Some(Arc::new(move |_, _| {
                let mut program = p.lock().unwrap();
                if program.is_none() {
                    *program = Some(open_to_write(&target).unwrap());
                }
            })),
            ..vol.hooks()
        };
        let out = case.apply(hooks).unwrap();
        assert!(matches!(out, Outcome::Applied(_)), "{vol:?} {add}: {out:?}");
        // On such a volume a new file has one name only.
        if !(add && vol == Vol::NoLinks) {
            writes(&program, b"more\n");
            case.holds_only(b"new content\nmore\n", "opened at once");
        }
    }
}

/// A program that has the file open for a moment only is not in the way: the look before anything is done waits for
/// it as long as every other step does.
#[test]
fn a_program_that_lets_go_soon_is_waited_for() {
    for vol in VOLS {
        let case = Case::new(false);
        let program: Program = Arc::new(Mutex::new(Some(open_to_write(&case.target()).unwrap())));
        let p = Arc::clone(&program);
        let hooks = TestHooks { before_wait: Some(Arc::new(move |_, _| drop(p.lock().unwrap().take()))), ..vol.hooks() };
        let out = case.apply(hooks).unwrap();
        assert!(program.lock().unwrap().is_none(), "{vol:?}: nobody waited");
        assert!(matches!(out, Outcome::Applied(_)), "{vol:?}: {out:?}");
        case.holds_only(NEW, "waited for");
    }
}
