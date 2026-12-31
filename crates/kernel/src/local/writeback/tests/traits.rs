//! What a file has besides its content: its name as the user's disk spells it, its permission bits, and on Windows
//! whether it is hidden. A write-back keeps them, and an undo gives them back.

use super::*;
use crate::local::journal::{self, Direction, Traits};
use crate::local::writeback::helpers::marks_to_give;
use crate::util::test_dir;
use std::fs;
use std::path::Path;

fn applied(data: &Path, req: &Request) {
    let out = plain_writer().apply(data, req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
}

fn undone(data: &Path, record: &str, id: &str) {
    applied(data, &undo_request(&data.join(record), id).unwrap());
}

fn marks_of(path: &Path) -> u32 {
    marks(&fs::symlink_metadata(path).unwrap())
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// Of one file with content, `with` set on it: written over, deleted, and each taken back.
fn kept_and_given_back(label: &str, set: &dyn Fn(&Path)) {
    let (root, data, src) = (test_dir(&format!("{label}-root")), test_dir(&format!("{label}-data")), test_dir(&format!("{label}-src")));
    let (m, d) = (root.join("m.txt"), root.join("d.txt"));
    let (hm, hd) = (write_file(&root, "m.txt", b"old m"), write_file(&root, "d.txt", b"old d"));
    set(&m);
    set(&d);
    let before = (marks_of(&m), marks_of(&d));
    let (new, hash) = write_src(&src, "new", b"new m");
    applied(&data, &mk_req("wb_t", &root, vec![mk_modify("m.txt", hm, new, hash), mk_delete("d.txt", hd)]));
    assert_eq!((fs::read(&m).unwrap(), marks_of(&m)), (b"new m".to_vec(), before.0));
    assert!(!d.exists());
    undone(&data, "wb_t", "un_t");
    assert_eq!((fs::read(&m).unwrap(), fs::read(&d).unwrap()), (b"old m".to_vec(), b"old d".to_vec()));
    assert_eq!((marks_of(&m), marks_of(&d)), before);
    assert_no_tmp(&root);
}

#[cfg(windows)]
mod on_windows {
    use super::*;
    use crate::local::writeback::helpers::{HIDDEN, SYSTEM};

    fn set(path: &Path, attributes: u32) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let sign = |bit: u32, name: &str| format!("{}{name}", if attributes & bit == 0 { '-' } else { '+' });
        let args = [sign(HIDDEN, "h"), sign(SYSTEM, "s")];
        let out = std::process::Command::new("attrib").args(args).arg(path).creation_flags(CREATE_NO_WINDOW).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(marks_of(path), attributes);
    }

    #[test]
    fn a_hidden_file_stays_hidden_and_comes_back_hidden() {
        for (n, bits) in [HIDDEN, SYSTEM, HIDDEN | SYSTEM, 0].into_iter().enumerate() {
            kept_and_given_back(&format!("wt-hidden{n}"), &|path| set(path, bits));
        }
    }

    // Shown by the user since: theirs, and an undo does not hide it again.
    #[test]
    fn what_the_user_did_to_the_marks_since_stays() {
        let (root, data, src) = (test_dir("wt-shown-root"), test_dir("wt-shown-data"), test_dir("wt-shown-src"));
        let old = write_file(&root, "m.txt", b"old");
        set(&root.join("m.txt"), HIDDEN);
        let (new, hash) = write_src(&src, "new", b"new");
        applied(&data, &mk_req("wb_t", &root, vec![mk_modify("m.txt", old, new, hash)]));
        set(&root.join("m.txt"), 0);
        undone(&data, "wb_t", "un_t");
        assert_eq!((fs::read(root.join("m.txt")).unwrap(), marks_of(&root.join("m.txt"))), (b"old".to_vec(), 0));
    }

    // A record from before the marks were kept: nobody knows them, so those of now stay.
    #[test]
    fn an_old_record_changes_no_marks() {
        let (root, data, src) = (test_dir("wt-old-root"), test_dir("wt-old-data"), test_dir("wt-old-src"));
        let old = write_file(&root, "m.txt", b"old");
        let (new, hash) = write_src(&src, "new", b"new");
        applied(&data, &mk_req("wb_t", &root, vec![mk_modify("m.txt", old, new, hash)]));
        let record = data.join("wb_t");
        let mut journal = journal::read(&record).unwrap();
        assert_eq!(journal.ops[0].traits.before, Some(0));
        journal.ops[0].traits = Traits::default();
        journal::write(&record, &journal).unwrap();
        assert!(!fs::read_to_string(record.join(journal::JOURNAL_FILE)).unwrap().contains("traits"));
        set(&root.join("m.txt"), HIDDEN);
        undone(&data, "wb_t", "un_t");
        assert_eq!((fs::read(root.join("m.txt")).unwrap(), marks_of(&root.join("m.txt"))), (b"old".to_vec(), HIDDEN));
    }

    // Taken back in the middle, by the program that failed or by the next start: as before, marks and all.
    #[test]
    fn a_rollback_gives_the_marks_back() {
        let (root, data, src) = (test_dir("wt-roll-root"), test_dir("wt-roll-data"), test_dir("wt-roll-src"));
        let (a, b) = (write_file(&root, "a.txt", b"old a"), write_file(&root, "b.txt", b"old b"));
        set(&root.join("a.txt"), HIDDEN);
        let (new, hash) = write_src(&src, "new", b"new");
        let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() };
        let req = mk_req("wb_t", &root, vec![mk_modify("a.txt", a, new.clone(), hash.clone()), mk_modify("b.txt", b, new, hash)]);
        writer(hooks).apply(&data, &req).unwrap_err();
        fs::write(root.join("b.txt"), b"the user's").unwrap();
        // The user's file is in the way, so the first one goes back as well.
        plain_writer().recover(&data).unwrap();
        assert_eq!((fs::read(root.join("a.txt")).unwrap(), marks_of(&root.join("a.txt"))), (b"old a".to_vec(), HIDDEN));
    }
}

#[cfg(unix)]
mod on_unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn set(path: &Path, bits: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    }

    #[test]
    fn the_permission_bits_stay_and_come_back() {
        for bits in [0o644, 0o640, 0o600, 0o664] {
            kept_and_given_back(&format!("wt-bits{bits:o}"), &|path| set(path, bits));
        }
    }

    // The copy knows less than the disk: only the content was changed, and the file was made a program after it was
    // copied. What the member left alone is not taken from the user.
    #[test]
    fn what_the_member_left_alone_is_as_the_user_has_it() {
        for bits in [0o755, 0o700, 0o750, 0o644] {
            for mode in [MODE_FILE, MODE_EXEC] {
                let (root, data) = (test_dir("wt-left-root"), test_dir("wt-left-data"));
                let hash = write_file(&root, "run.sh", b"x");
                set(&root.join("run.sh"), bits);
                let (new, new_hash) = write_src(&data, "new", b"y");
                let mut change = mk_modify("run.sh", hash, new, new_hash);
                (change.old_mode, change.new_mode) = (Some(mode), Some(mode));
                applied(&data, &mk_req("wb_t", &root, vec![change]));
                assert_eq!(marks_of(&root.join("run.sh")), bits, "{bits:o} {mode:o}");
                undone(&data, "wb_t", "un_t");
                assert_eq!(marks_of(&root.join("run.sh")), bits, "{bits:o} {mode:o}");
            }
        }
    }

    // Made a program: only by those who can read it. One that is a program stays as it is. And back.
    #[test]
    fn a_change_of_the_mode_gives_nobody_a_new_right() {
        for (was, becomes) in [(0o644, 0o755), (0o600, 0o700), (0o640, 0o750), (0o700, 0o700), (0o750, 0o750)] {
            let (root, data) = (test_dir(&format!("wt-x{was:o}-root")), test_dir(&format!("wt-x{was:o}-data")));
            let hash = write_file(&root, "run.sh", b"x");
            set(&root.join("run.sh"), was);
            let old_mode = if was & 0o111 == 0 { MODE_FILE } else { MODE_EXEC };
            if old_mode == MODE_EXEC {
                let (new, new_hash) = write_src(&data, "new", b"y");
                let mut change = mk_modify("run.sh", hash, new, new_hash);
                (change.old_mode, change.new_mode) = (Some(MODE_EXEC), Some(MODE_EXEC));
                applied(&data, &mk_req("wb_t", &root, vec![change]));
            } else {
                applied(&data, &mk_req("wb_t", &root, vec![mk_chmod("run.sh", hash, old_mode, MODE_EXEC)]));
            }
            assert_eq!(marks_of(&root.join("run.sh")), becomes, "{was:o}");
            undone(&data, "wb_t", "un_t");
            assert_eq!(marks_of(&root.join("run.sh")), was, "{was:o}");
        }
    }

    // Stopped with the mode given and the journal not saying so: the next start does it again, and the record still
    // has what it was before.
    #[test]
    fn a_mode_given_twice_is_still_taken_back() {
        let (root, data) = (test_dir("wt-twice-root"), test_dir("wt-twice-data"));
        let hash = write_file(&root, "run.sh", b"x");
        set(&root.join("run.sh"), 0o640);
        let hooks = TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() };
        writer(hooks).apply(&data, &mk_req("wb_t", &root, vec![mk_chmod("run.sh", hash, MODE_FILE, MODE_EXEC)])).unwrap_err();
        assert_eq!(marks_of(&root.join("run.sh")), 0o750);
        plain_writer().recover(&data).unwrap();
        assert_eq!(marks_of(&root.join("run.sh")), 0o750);
        undone(&data, "wb_t", "un_t");
        assert_eq!(marks_of(&root.join("run.sh")), 0o640);
    }
}

// The user has `A.TXT` and the member calls it `a.txt`: written over, deleted, and each taken back, the file has the
// name the user gave it.
#[test]
fn the_users_file_keeps_its_name_whatever_the_member_calls_it() {
    if !volume_ignores_case(&test_dir("wt-name-probe")) {
        return;
    }
    let (root, data, src) = (test_dir("wt-name-root"), test_dir("wt-name-data"), test_dir("wt-name-src"));
    let (ha, hb) = (write_file(&root, "Src/A.TXT", b"old a"), write_file(&root, "Src/B.TXT", b"old b"));
    let before = snapshot(&root);
    let (new, hash) = write_src(&src, "new", b"new a");
    applied(&data, &mk_req("wb_t", &root, vec![mk_modify("src/a.txt", ha, new, hash), mk_delete("src/b.txt", hb)]));
    assert_eq!(names_in(&root.join("Src")), ["A.TXT"]);
    assert_eq!(fs::read(root.join("Src/A.TXT")).unwrap(), b"new a");
    let spelled: Vec<Option<String>> = journal::read(&data.join("wb_t")).unwrap().ops.into_iter().map(|op| op.traits.spelled).collect();
    assert_eq!(spelled, [Some("Src/A.TXT".to_string()), Some("Src/B.TXT".to_string())]);
    undone(&data, "wb_t", "un_t");
    assert_eq!(snapshot(&root), before);
}

// A record can be damaged or tampered with: the other name is held to the same rules as the path.
#[test]
fn a_name_in_the_record_that_leads_elsewhere_is_refused() {
    let (root, data) = (test_dir("wt-bad-root"), test_dir("wt-bad-data"));
    let hash = write_file(&root, "d.txt", b"old");
    applied(&data, &mk_req("wb_t", &root, vec![mk_delete("d.txt", hash)]));
    let record = data.join("wb_t");
    let good = journal::read(&record).unwrap();
    for bad in ["../d.txt", "other.txt", "sub/d.txt", "d.txt/"] {
        let mut journal = good.clone();
        journal.ops[0].traits.spelled = Some(bad.into());
        journal::write(&record, &journal).unwrap();
        assert!(undo_request(&record, "un_t").is_err(), "{bad}");
    }
}

#[test]
fn the_marks_to_give() {
    let traits = Traits { before: Some(2), after: Some(3), ..Traits::default() };
    let give = |traits: &Traits, now| marks_to_give(traits, Direction::Restore, now, Some(MODE_FILE));
    assert_eq!((give(&traits, None), give(&traits, Some(3))), (Some(2), Some(2)));
    assert_ne!(give(&traits, Some(4)), Some(2), "changed since by the user");
    assert_eq!(give(&Traits::default(), None), None);
}
