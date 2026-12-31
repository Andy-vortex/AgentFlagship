//! [`Writer::touch`] is the one way to the files of the user, and its rule holds on its own: whatever the step
//! before it did or failed to look at.

use super::super::guard::Act;
use super::*;
use crate::local::journal::{self, Journal, JournalState, OpStatus, Phase};
use crate::util::test_dir;

/// Every call in the write-back that makes, moves, removes or changes something, by the file it is in. One more has
/// to go through `touch`, or be argued for at the top of `guard.rs`.
#[test]
fn nothing_else_changes_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/local/writeback");
    let calls = [
        "fs::rename(",
        "hard_link(",
        "remove_file(",
        "set_permissions(",
        "create_new(true)",
        "fs::write(",
        "create_dir(",
        "remove_dir(",
        "Held::remove",
    ];
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let code: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
        for call in calls {
            let n: usize = code.iter().map(|line| line.matches(call).count()).sum();
            if n > 0 {
                found.insert((name.clone(), call), n);
            }
        }
    }
    let known: BTreeMap<(String, &str), usize> = [
        // `touch`.
        ("guard.rs", "fs::rename(", 1),
        ("guard.rs", "hard_link(", 1),
        ("guard.rs", "remove_file(", 1),
        ("guard.rs", "Held::remove", 1),
        ("guard.rs", "set_permissions(", 1),
        // The folders of new files.
        ("exec.rs", "create_dir(", 1),
        ("helpers.rs", "remove_dir(", 3),
        // The temporary file; in `helpers.rs` the folder of the journal and its discarded mark too.
        ("helpers.rs", "create_new(true)", 2),
        ("helpers.rs", "set_permissions(", 1),
        ("helpers.rs", "remove_file(", 3),
        ("helpers.rs", "fs::rename(", 1),
        ("helpers.rs", "create_dir(", 1),
        ("place.rs", "remove_file(", 2),
        // The probe files; and what a test puts in the place of `rename_no_replace`.
        ("place.rs", "create_new(true)", 1),
        ("mod.rs", "create_new(true)", 1),
        ("mod.rs", "hard_link(", 1),
        ("mod.rs", "remove_file(", 1),
        ("mod.rs", "fs::rename(", 1),
    ]
    .map(|(file, call, n)| ((file.to_string(), call), n))
    .into();
    assert_eq!(found, known);
}

/// A write-back of `sub/a.txt` (or `a.txt`) that stopped with the old file set aside and nothing in its place.
struct Cut {
    base: crate::util::TestDir,
    root: PathBuf,
    jdir: PathBuf,
    journal: Journal,
    target: PathBuf,
    old: PathBuf,
}

fn cut(rel: &str) -> Cut {
    let base = test_dir("touch");
    let root = base.join("root");
    let (s, n) = write_src(&base.join("src"), "a", b"new");
    let change = mk_modify(rel, write_file(&root, rel, b"old"), s, n);
    let hooks = TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() };
    writer(hooks).apply(&base.join("data"), &mk_req("cut", &root, vec![change])).unwrap_err();
    let jdir = base.join("data/cut");
    let journal = journal::read(&jdir).unwrap();
    let target = root.join(rel);
    let old = target.with_file_name(&journal.ops[0].old);
    assert!(!target.exists() && fs::read(&old).unwrap() == b"old");
    Cut { base, root, jdir, journal, target, old }
}

impl Cut {
    fn touch(&mut self, act: Act<'_>) -> io::Result<bool> {
        let real_root = crate::orchestrator::git_run::realpath(&self.base.join("root")).unwrap();
        plain_writer().touch(&mut JournalCtx { jdir: &self.jdir, real_root: &real_root, journal: &mut self.journal }, 0, act)
    }
}

// The only one there is stays, whichever way the write-back goes and although there is a good backup.
#[test]
fn the_only_file_from_before_is_not_removed() {
    for state in [JournalState::Prepared, JournalState::RollingBack] {
        for there in [None, Some(b"new".as_slice())] {
            let mut cut = cut("sub/a.txt");
            cut.journal.state = state;
            if let Some(bytes) = there {
                fs::write(&cut.target, bytes).unwrap();
            }
            let old = cut.old.clone();
            let dropped = cut.touch(Act::Drop { path: &old, counted: false });
            // Written, and wanted: that is the one case in which it is not needed any more.
            let done = state == JournalState::Prepared && there.is_some();
            assert_eq!((dropped.is_ok(), old.exists()), (done, !done), "{state:?} {there:?}: {dropped:?}");
        }
    }
}

// The user has content of their own there, and the backup is gone: what is removed is copied first.
#[test]
fn a_file_from_before_without_a_backup_is_copied_first() {
    for state in [JournalState::Prepared, JournalState::RollingBack] {
        let mut cut = cut("sub/a.txt");
        cut.journal.state = state;
        fs::write(&cut.target, b"users").unwrap();
        fs::remove_file(cut.jdir.join("pre/0")).unwrap();
        let old = cut.old.clone();
        assert!(cut.touch(Act::Drop { path: &old, counted: false }).unwrap() && !old.exists(), "{state:?}");
        let copies = &cut.journal.ops[0].rescued;
        assert_eq!(copies.len(), 1, "{state:?}: {copies:?}");
        assert_eq!(fs::read(cut.jdir.join(&copies[0])).unwrap(), b"old", "{state:?}");
    }
}

// A file in the folder itself has no other folder above it to look at: the folder has to be looked at too.
#[test]
fn a_root_that_gave_way_to_a_link_is_not_gone_through() {
    let mut cut = cut("a.txt");
    let real_root = crate::orchestrator::git_run::realpath(&cut.root).unwrap();
    let other = cut.base.join("other");
    write_file(&other, "a.txt", b"somebody else's");
    fs::rename(&cut.root, cut.base.join("moved")).unwrap();
    make_dir_link(&cut.root, &other);
    let before = snapshot(&other);
    let (target, aside) = (cut.target.clone(), cut.target.with_file_name(&cut.journal.ops[0].rtmp));
    let mut ctx = JournalCtx { jdir: &cut.jdir, real_root: &real_root, journal: &mut cut.journal };
    assert!(plain_writer().touch(&mut ctx, 0, Act::Aside(&target, &aside)).is_err());
    assert_eq!(snapshot(&other), before);
}

// The user saves in the moment in which the member's version is taken away again: theirs is the one that stays
// under the name, not a copy that they would have to look for.
#[test]
fn what_is_saved_while_the_old_file_is_put_back_stays_in_its_place() {
    for vol in [Vol::Links, Vol::NoLinks] {
        let (root, data, src) = (test_dir("touch-r"), test_dir("touch-d"), test_dir("touch-s"));
        let (s, n) = write_src(&src, "a", b"new");
        let change = mk_modify("a.txt", write_file(&root, "a.txt", b"old"), s, n);
        let crash = TestHooks { crash: Some(CrashPoint::AfterPlaced(0)), ..vol.hooks() };
        writer(crash).apply(&data, &mk_req("saved", &root, vec![change])).unwrap_err();
        let (target, saved) = (root.join("a.txt"), std::sync::atomic::AtomicBool::new(false));
        // Asked right before every step: the first one takes the member's version out of its place.
        let save: FailAttemptHook = std::sync::Arc::new(move |_, _| {
            if !saved.swap(true, std::sync::atomic::Ordering::SeqCst) {
                assert_eq!(fs::read(&target).unwrap(), b"new");
                fs::write(&target, b"users").unwrap();
            }
            None
        });
        let hooks = TestHooks { fail_attempt: Some(save), ..vol.hooks() };
        let (_, told) = writer(hooks).recover_each(&data, |_| false).unwrap().remove(0);
        let told = told.unwrap();
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"users", "{vol:?}: {told:?}");
        assert_eq!((told.kept_user, told.not_restored), (vec!["a.txt".to_string()], vec![]), "{vol:?}");
        let op = &journal::read(&data.join("saved")).unwrap().ops[0];
        assert!(matches!((op.status, op.phase), (OpStatus::Kept, Phase::M2)), "{vol:?}: {op:?}");
        assert_no_tmp(&root);
    }
}
