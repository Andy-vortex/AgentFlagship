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
        drop(program);
        fs::remove_dir_all(case.data.join("lw1")).unwrap();
        assert!(matches!(case.apply(vol.hooks()).unwrap(), Outcome::Applied(_)), "{vol:?} {delete}");
    }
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
        fs::remove_dir_all(case.data.join("lw1")).unwrap();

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
        assert!(told.is_err(), "{vol:?}: {told:?}");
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
