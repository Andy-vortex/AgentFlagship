//! The end of a write-back is on the disk, under the name of its journal, and then something fails: each step
//! that can, alone and with each one after it. What the user is told has to be so all the same.

use std::cell::RefCell;
use std::rc::Rc;

use super::super::evidence_tests::{end_written, refusing, refusing_code};
use super::*;

const MAKE: &str = "make the folder of what is over";
const FILE: &str = "file the journal";
const READ: &str = "read the journal";
/// The steps that write the end once more, when it is not sure that it is there.
const WRITE: [&str; 6] = [
    "open the new journal",
    "write the new journal",
    "sync the new journal",
    "rename the new journal",
    "open the folder to sync it",
    "sync the folder",
];
/// What the user is told until that is sure.
const UNSURE: &str = "没能确认这个结果已经存稳";

/// The end of the journal is on the disk, wherever its folder is.
fn is_over(data: &Path) -> bool {
    let read = |dir: &str| fs::read(data.join(dir).join(ID).join(journal::JOURNAL_FILE)).ok();
    let journal = read("journal").or_else(|| read("history")).and_then(|raw| serde_json::from_slice::<Journal>(&raw).ok());
    journal.is_some_and(|journal| !journal.is_open())
}

/// A start of the program in which the steps of these numbers fail, counted from when the write-back is over. With
/// the names of those that did.
fn settle(bench: &Bench, c: &Combo, refused: &[usize]) -> (std::collections::HashMap<String, Fate>, Vec<&'static str>) {
    let wanted: HashSet<String> = if c.wanted { [ID.to_string()].into() } else { HashSet::new() };
    let (data, refused) = (bench.base.join("data"), refused.to_vec());
    let (mut passed, failed) = (0, Rc::new(RefCell::new(Vec::new())));
    let names = failed.clone();
    let refuse = move |what: &'static str, _: &Path| {
        let refuse = is_over(&data) && {
            passed += 1;
            refused.contains(&(passed - 1))
        };
        if refuse {
            names.borrow_mut().push(what);
        }
        refuse
    };
    let fates = refusing(refuse, || settle_journals(&bench.place, &wanted)).unwrap();
    (fates, failed.take())
}

/// All that the user is told.
fn words(c: &Combo, fates: &std::collections::HashMap<String, Fate>) -> String {
    let record = json!({"id": ID, "state": "writing", "message": "", "done": "已写回你的文件夹：改了 2 个文件。"});
    let said = after(record, fates.get(ID), !c.wanted)["message"].as_str().unwrap().to_string();
    said + &stuck(fates).unwrap_or_default()
}

/// The places it names outside the folder of the user.
fn places(said: &str) -> Vec<PathBuf> {
    said.split(['“', '”']).map(PathBuf::from).filter(|path| path.is_absolute()).collect()
}

fn cases() -> Vec<(&'static str, Combo, bool)> {
    let going_on = |status, phase| Stage { state: JournalState::Prepared, status, phase, dir: Direction::Forward, both: false };
    let base = Combo {
        kind: OpKind::Modify,
        by_rename: false,
        stage: going_on(OpStatus::Pending, Phase::M1),
        sub: Sub::There,
        target: Old,
        tmp: New,
        old: Nothing,
        backup: Backup::Good,
        other_changed: false,
        wanted: true,
    };
    let back = Stage { state: JournalState::RollingBack, status: OpStatus::Done, phase: Phase::M1, dir: Direction::Restore, both: false };
    let deletion = Combo { kind: OpKind::Delete, by_rename: true, stage: going_on(OpStatus::Pending, Phase::D1), tmp: Nothing, ..base };
    vec![
        ("a change, carried through", base, true),
        (
            "a change nobody wants, taken back",
            Combo { wanted: false, target: New, tmp: Nothing, stage: going_on(OpStatus::Done, Phase::M4), ..base },
            false,
        ),
        ("a change that was being taken back", Combo { stage: back, target: New, tmp: Nothing, wanted: false, ..base }, false),
        ("a change the user came into, with the backup named", Combo { target: Users, ..base }, false),
        ("a deletion, carried through", deletion, true),
        ("a deletion nobody wants, taken back", Combo { target: Nothing, old: Old, wanted: false, ..deletion }, false),
        (
            "a new file, carried through",
            Combo { kind: OpKind::Add, stage: going_on(OpStatus::Pending, Phase::A1), target: Nothing, backup: Backup::Missing, ..base },
            true,
        ),
    ]
}

// On the Mac that runs the tests, opening the folder of the journal failed right after its end was written
// there: the user was told that the write-back was not done, with a backup in a folder that was just moved.
#[test]
fn whatever_fails_once_a_write_back_is_over_the_user_is_told_what_is_so() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    let (mut steps, mut named, mut runs, mut later, mut unsure) = (HashSet::new(), 0, 0, 0, 0);
    let mut wrong = Vec::new();
    for (what, c, forward) in cases() {
        // As it is without a fault: the matrix judges that one.
        let (found, said) = bench.run(&c);
        assert_eq!((found, bench.place.history(ID).exists()), (Vec::new(), true), "{what}: {said:?}");
        let root = bench.base.join("root");
        let as_ever = tree(&root);
        let mut first = 0;
        'first: loop {
            for second in first.. {
                bench.set_up(&c);
                let (fates, failed) = settle(&bench, &c, &[first, second]);
                let now = tree(&root);
                *bench.there.borrow_mut() = everything(&bench);
                if failed.is_empty() {
                    break 'first;
                }
                if second > first && failed.len() < 2 {
                    break;
                }
                runs += 1;
                steps.extend(failed.iter().copied());
                let said = words(&c, &fates);
                let mut says = |why: &str| wrong.push(format!("{what}, with {failed:?} refused: {why}: {said}"));
                // (a) The files are what the end says: all of the member's, or all as before but for the user's own.
                if now != as_ever {
                    says("the folder is not as without the fault");
                }
                // (b) It is over, and nobody says anything else; nobody says how where that cannot be read.
                match fates.get(ID) {
                    Some(Fate::Forward(_)) if forward => {}
                    Some(Fate::Back(_)) if !forward => {}
                    Some(Fate::Unreadable) if failed.contains(&READ) && said.contains("读不出来") => {}
                    // The end was not confirmed, and neither was it when it was written once more.
                    Some(Fate::Unsure { forward: ended, .. }) if *ended == forward && said.contains(UNSURE) => {
                        unsure += 1;
                        if failed.len() < 2 || !failed.iter().all(|step| WRITE.contains(step)) {
                            says("it could have been confirmed");
                        }
                    }
                    _ => says("that is not what it came to"),
                }
                if ["没有做完", "还没收拾完", "还没恢复", "写了一半", "还没开始写"].iter().any(|not| said.contains(not))
                    || stuck(&fates).is_some() != said.contains(UNSURE)
                {
                    says("it is over");
                }
                // (c) Every place that is named is there, whether the journal could be filed or not.
                let filed = bench.place.history(ID).exists();
                if !filed && ![MAKE, FILE, READ].iter().any(|step| failed.contains(step)) && !said.contains(UNSURE) {
                    says("not filed, and nothing kept it from that");
                }
                for place in places(&said) {
                    named += 1;
                    later += usize::from(!filed);
                    if !place.is_file() {
                        says("nothing is there");
                    }
                    if said.contains("程序还没能把这次的记录归档") == filed {
                        says("it is not said whether that is where they stay");
                    }
                }
                // The next look files what could not be, and a record that is told again names the places as they are then.
                let (again, failed) = settle(&bench, &c, &[]);
                assert!(failed.is_empty() && again.contains_key(ID) != filed && bench.place.history(ID).exists());
                let told = bench.place.refiled(json!({ "message": said }))["message"].as_str().unwrap().to_string();
                if told.contains("归档") {
                    says("it is filed now");
                }
                let all = places(&told).into_iter().chain(places(&words(&c, &again)).into_iter().filter(|_| !filed));
                if !all.into_iter().all(|place| place.is_file()) || tree(&root) != as_ever {
                    says("nothing is there after the next look either");
                }
            }
            first += 1;
        }
    }
    println!("{runs} runs, {named} places named, {later} of them before the journal was filed");
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    let all: HashSet<&str> = WRITE.into_iter().chain([READ, MAKE, FILE]).collect();
    assert_eq!(steps, all, "every step that can fail did");
    assert!(named > later && later > 0 && unsure > 0);
}

/// What the bench has to know for the next combination.
fn everything(bench: &Bench) -> BTreeMap<String, Found> {
    let mut all: BTreeMap<String, Found> = tree(&bench.base.join("root")).into_iter().map(|(rel, f)| (format!("root/{rel}"), f)).collect();
    all.extend(tree(&bench.base.join("world")).into_iter().map(|(rel, f)| (format!("world/{rel}"), f)));
    all.insert("world".into(), Found::Folder);
    all
}

// What was missing when it failed on the Mac: which step it was, and what the system said.
#[test]
fn a_combination_that_goes_wrong_says_which_step_the_system_refused() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    let (_, c, _) = cases().remove(0);
    forget();
    let (found, said) = refusing(|what, _| what == "rename the new journal", || bench.run(&c));
    assert!(found.iter().any(|one| one.starts_with("still open")), "{found:?} {said:?}");
    let seen = bench.evidence(std::time::Duration::ZERO);
    let text = report(&[(format!("{c:?}"), found, seen)]);
    for words in [
        "times refused: rename the new journal: ",
        "raw_os_error Some(5)",
        "times logged: \"写回日志没有处理完\" Io { context: ",
        "wb-model/journal.json ",
        "wb-model/pre/0 ",
        "  Prepared, outcome None: sub/a.txt Modify Pending",
    ] {
        assert!(text.contains(words), "{words} is not in\n{text}");
    }
    assert!(!text.contains("wb-model/journal.json."), "refused rename must not leave a temp file in\n{text}");
}

// The other way round: everything is done, but its end did not get its name. It is still open then, and nobody
// may take it for over: the program looks again, and until then keeps everything else out of the folder.
#[test]
fn an_end_that_did_not_reach_the_disk_is_not_told_as_one() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    for (what, c, _) in cases() {
        for step in ["sync the new journal", "rename the new journal"] {
            let refuse = move |now: &'static str, at: &Path| {
                if now != step {
                    return false;
                }
                fs::read_dir(at).ok().into_iter().flatten().flatten().any(|entry| {
                    entry.file_name().to_str().is_some_and(journal::is_tmp_name)
                        && fs::read(entry.path())
                            .ok()
                            .and_then(|raw| serde_json::from_slice::<Journal>(&raw).ok())
                            .is_some_and(|new| !new.is_open())
                })
            };
            let (found, said) = refusing(refuse, || bench.run(&c));
            // The judge knows of every file and place in it whether it is so. That it is open is what was asked for, and
            // where all is back but for the record there is no file to name.
            let known = [
                "still open, with the folder",
                "I2: nobody says what is not back",
                "I2: a sentence nobody knows: 有的文件可能已经写进去了",
            ];
            let wrong: Vec<&String> = found.iter().filter(|one| !known.iter().any(|known| one.starts_with(known))).collect();
            assert!(found[0].starts_with(known[0]) && wrong.is_empty(), "{what}, {step}: {found:?}");
            assert_eq!(said.len(), 2, "{what}, {step}: something else may go on in the folder: {said:?}");
        }
    }
}

// An undo has the same end, and the same things can go wrong with it.
#[test]
fn an_undo_that_is_over_is_told_as_over_too() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    let (_, c, _) = cases().remove(0);
    for times in [1, usize::MAX] {
        bench.set_up(&c);
        let (from, id) = (bench.place.journal(), "un-model");
        let mut journal = journal::read(&from.join(ID)).unwrap();
        journal.id = id.into();
        journal::write(&from.join(ID), &journal).unwrap();
        fs::rename(from.join(ID), from.join(id)).unwrap();
        let mut left = times;
        let refuse = move |what: &'static str, at: &Path| {
            let over = what == "sync the folder" && end_written(at);
            let refuse = over && left > 0;
            left -= usize::from(refuse);
            refuse
        };
        let fates = refusing(refuse, || settle_journals(&bench.place, &HashSet::new())).unwrap();
        let undo = json!({"id": id, "state": "writing"});
        let (now, said) = super::super::undo::after(&bench.place, "wb-none", &undo, fates.get(id), false);
        assert!(!said.contains("没有做完") && !said.contains("停在"), "{said}");
        if times == 1 {
            assert!(matches!(fates.get(id), Some(Fate::Forward(_))) && stuck(&fates).is_none(), "{fates:?}");
            assert_eq!(now["state"], "undone");
            fs::remove_dir_all(bench.place.history(id)).unwrap();
        } else {
            assert!(matches!(fates.get(id), Some(Fate::Unsure { forward: true, .. })), "{fates:?}");
            assert!(said.contains(UNSURE) && stuck(&fates).is_some_and(|why| why.contains(UNSURE)), "{said}");
            assert_eq!((&now["state"], &now["id"]), (&json!("writing"), &json!(id)));
            fs::remove_dir_all(from.join(id)).unwrap();
        }
        *bench.there.borrow_mut() = everything(&bench);
    }
}

// Nothing is known then, so nothing else may be said: not that the folder is as it was either.
#[test]
fn of_a_record_that_cannot_be_read_nothing_is_said_but_that() {
    let record = json!({"id": ID, "state": "writing", "message": ""});
    let start = "写回的记录读不出来了，没法确认写到了哪一步。请自己看一眼文件夹里的内容";
    for (given_up, end) in
        [(true, "。"), (false, "；过一会儿可以在恢复区点“写回文件夹”再试一次。一直这样的话，确认内容没问题就结束这一轮。")]
    {
        let now = after(record.clone(), Some(&Fate::Unreadable), given_up);
        assert_eq!(now["message"], format!("{start}{end}"));
        assert_eq!((&now["id"], &now["state"]), (&json!(ID), &json!("unfinished")));
    }
}

// What the disk refused is in the log of the program, with what the system said.
#[test]
fn what_was_refused_after_the_end_is_in_the_log() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    let (_, c, _) = cases().remove(0);
    for (step, message) in [("sync the folder", "写回日志没有处理完"), (FILE, "写回记录没有归档")] {
        bench.set_up(&c);
        forget();
        let refuse = move |what: &'static str, at: &Path| what == step && end_written(at);
        refusing(refuse, || settle_journals(&bench.place, &[ID.to_string()].into())).unwrap();
        let system = std::io::Error::from_raw_os_error(5).to_string();
        let logged = crate::logging::taken_for_test();
        let known = |line: &Value| {
            let error = line["fields"]["error"].as_str().unwrap_or_default();
            line["message"] == message && (error.contains(&system) || error.contains("code: 5"))
        };
        assert!(logged.iter().any(known), "{step}: {logged:?}");
        settle_journals(&bench.place, &HashSet::new()).unwrap();
        *bench.there.borrow_mut() = everything(&bench);
    }
}

/// Representative subset of small-model combinations for journal-write fault injection during recovery:
/// covers Modify (RollingBack & Prepared), Delete, Add; both `by_rename`; both `wanted`; empty and
/// non-empty `half_written` (`RolledBack`/`M0` vs `Pending`/`Done`); `Good`/`Missing`/`Damaged` backup;
/// `There`/`Gone`/`Another`/`LinkBack` subfolder; and `tmp: Users` (which exercises `rescued/`).
fn recovery_fault_combos() -> Vec<(&'static str, Combo)> {
    let stage = |state, status, phase, dir, both| Stage { state, status, phase, dir, both };
    let base = Combo {
        kind: OpKind::Modify,
        by_rename: false,
        stage: stage(JournalState::RollingBack, OpStatus::RolledBack, Phase::M4, Direction::Restore, false),
        sub: Sub::There,
        target: Users,
        tmp: Users,
        old: Nothing,
        backup: Backup::Good,
        other_changed: true,
        wanted: false,
    };
    let mut out = Vec::new();
    for by_rename in [false, true] {
        let tag = if by_rename { "rename" } else { "link" };
        // CI-failing class: RollingBack + RolledBack/M4 (half_written is empty), with Users/New/Nothing/Old.
        out.push((if by_rename { "ci-case0-rename" } else { "ci-case0-link" }, Combo { by_rename, ..base }));
        out.push((
            if by_rename { "rb-empty-lost-rename" } else { "rb-empty-lost-link" },
            Combo { by_rename, backup: Backup::Missing, ..base },
        ));
        out.push((
            if by_rename { "rb-empty-damaged-rename" } else { "rb-empty-damaged-link" },
            Combo { by_rename, backup: Backup::Damaged, other_changed: false, ..base },
        ));
        out.push((
            if by_rename { "rb-empty-new-rename" } else { "rb-empty-new-link" },
            Combo { by_rename, target: New, tmp: Nothing, other_changed: false, ..base },
        ));
        out.push((
            if by_rename { "rb-empty-missing-rename" } else { "rb-empty-missing-link" },
            Combo { by_rename, target: Nothing, tmp: Nothing, backup: Backup::Missing, other_changed: false, ..base },
        ));
        out.push((
            if by_rename { "rb-empty-gone-rename" } else { "rb-empty-gone-link" },
            Combo { by_rename, sub: Sub::Gone, target: Nothing, tmp: Nothing, other_changed: true, ..base },
        ));
        out.push((
            if by_rename { "rb-empty-linkback-rename" } else { "rb-empty-linkback-link" },
            Combo { by_rename, sub: Sub::LinkBack, target: New, tmp: Nothing, other_changed: false, ..base },
        ));
        // RollingBack + Done/M1 (half_written non-empty).
        let rb_done = stage(JournalState::RollingBack, OpStatus::Done, Phase::M1, Direction::Restore, false);
        out.push((
            if by_rename { "rb-done-new-rename" } else { "rb-done-new-link" },
            Combo { by_rename, stage: rb_done, target: New, tmp: Users, other_changed: false, ..base },
        ));
        out.push((
            if by_rename { "rb-done-users-rename" } else { "rb-done-users-link" },
            Combo { by_rename, stage: rb_done, target: Users, tmp: Nothing, backup: Backup::Missing, ..base },
        ));
        // Prepared + Pending/M0 (half_written empty), wanted = false and wanted = true.
        let prep_m0 = stage(JournalState::Prepared, OpStatus::Pending, Phase::M0, Direction::Forward, false);
        for wanted in [false, true] {
            out.push((
                match (by_rename, wanted) {
                    (false, false) => "prep-m0-drop-link",
                    (false, true) => "prep-m0-want-link",
                    (true, false) => "prep-m0-drop-rename",
                    (true, true) => "prep-m0-want-rename",
                },
                Combo { by_rename, stage: prep_m0, target: Users, tmp: Users, wanted, ..base },
            ));
            out.push((
                match (by_rename, wanted) {
                    (false, false) => "prep-m0-new-drop-link",
                    (false, true) => "prep-m0-new-want-link",
                    (true, false) => "prep-m0-new-drop-rename",
                    (true, true) => "prep-m0-new-want-rename",
                },
                Combo { by_rename, stage: prep_m0, target: New, tmp: Nothing, backup: Backup::Good, other_changed: false, wanted, ..base },
            ));
        }
        // Prepared + Pending/M2 (half_written non-empty), wanted = false and wanted = true.
        let prep_m2 = stage(JournalState::Prepared, OpStatus::Pending, Phase::M2, Direction::Forward, false);
        for wanted in [false, true] {
            out.push((
                match (by_rename, wanted) {
                    (false, false) => "prep-m2-drop-link",
                    (false, true) => "prep-m2-want-link",
                    (true, false) => "prep-m2-drop-rename",
                    (true, true) => "prep-m2-want-rename",
                },
                Combo { by_rename, stage: prep_m2, target: New, tmp: Users, old: Old, wanted, ..base },
            ));
        }
        // Prepared + Done/M4 with both files written, wanted = false and wanted = true.
        let prep_m4 = stage(JournalState::Prepared, OpStatus::Done, Phase::M4, Direction::Forward, true);
        out.push((
            if by_rename { "prep-m4-drop-rename" } else { "prep-m4-drop-link" },
            Combo { by_rename, stage: prep_m4, target: New, tmp: Nothing, other_changed: false, wanted: false, ..base },
        ));
        out.push((
            if by_rename { "prep-m4-another-rename" } else { "prep-m4-another-link" },
            Combo { by_rename, stage: prep_m4, sub: Sub::Another, target: Users, tmp: Nothing, other_changed: true, wanted: true, ..base },
        ));
        let _ = tag;
    }
    // Delete & Add spot checks (including Add + Gone where `sub/a.txt` is absent and unseen).
    out.push((
        "delete-rb-empty-drop",
        Combo {
            kind: OpKind::Delete,
            stage: stage(JournalState::RollingBack, OpStatus::RolledBack, Phase::A3, Direction::Restore, false),
            target: Nothing,
            tmp: Nothing,
            backup: Backup::Good,
            other_changed: true,
            wanted: false,
            ..base
        },
    ));
    out.push((
        "add-prep-a0-gone-drop",
        Combo {
            kind: OpKind::Add,
            stage: stage(JournalState::Prepared, OpStatus::Pending, Phase::A0, Direction::Forward, false),
            sub: Sub::Gone,
            target: Nothing,
            tmp: Nothing,
            backup: Backup::Missing,
            other_changed: false,
            wanted: false,
            ..base
        },
    ));
    out.push((
        "add-prep-a1-gone-drop",
        Combo {
            kind: OpKind::Add,
            stage: stage(JournalState::Prepared, OpStatus::Pending, Phase::A1, Direction::Forward, false),
            sub: Sub::Gone,
            target: Nothing,
            tmp: Nothing,
            backup: Backup::Missing,
            other_changed: false,
            wanted: false,
            ..base
        },
    ));
    out
}

/// Whether every file on disk after the run is already as before or the user's own, and the folder is in place.
fn all_already_back_or_users(bench: &Bench, c: &Combo) -> bool {
    if matches!(c.sub, Sub::Gone | Sub::LinkBack | Sub::LinkOut) {
        return false;
    }
    let root = bench.base.join("root");
    let now = tree(&root);
    let scene = Scene { c, root: &root, now, wrong: Vec::new(), forward: false };
    [A, Z].into_iter().all(|rel| scene.is_old(rel) || scene.is_users(rel))
}

// Whatever step of writing the journal (or syncing `rescued/`) fails during recovery, with ENOENT(2) or EIO(5),
// whether the run was given up or not and whether `half_written` is empty or not, every I1/I1b/I2/I3/I4/I5
// invariant still holds.
#[test]
fn journal_write_failure_in_recovery_still_tells_where_every_old_file_is() {
    journal::NO_SYNC.set(true);
    let bench = Bench::new();
    let combos = recovery_fault_combos();
    let mut wrong = Vec::new();
    let mut hit_steps: HashSet<(&'static str, i32)> = HashSet::new();
    let mut hit_rescued = 0usize;
    let mut runs = 0usize;

    for (name, c) in &combos {
        for step in WRITE {
            for code in [2i32, 5i32] {
                let fired = Rc::new(RefCell::new(false));
                let fired_in = fired.clone();
                let refuse = move |what: &'static str, at: &Path| {
                    if what == step && !end_written(at) {
                        *fired_in.borrow_mut() = true;
                        Some(code)
                    } else {
                        None
                    }
                };
                forget();
                let (found, said) = refusing_code(refuse, || bench.run(c));
                runs += 1;
                if *fired.borrow() {
                    hit_steps.insert((step, code));
                }
                let all_ok_files = all_already_back_or_users(&bench, c);
                let bad: Vec<&String> = found
                    .iter()
                    .filter(|one| {
                        if *fired.borrow() && one.starts_with("still open, with the folder") {
                            return false;
                        }
                        if *fired.borrow() && all_ok_files && one.starts_with("I2: nobody says what is not back") {
                            return false;
                        }
                        true
                    })
                    .collect();
                if !bad.is_empty() {
                    wrong.push(format!("{name} ({step}, code={code}): {bad:?}\n  said: {said:?}"));
                }
                if *name == "ci-case0-link" && step == "rename the new journal" && code == 2 {
                    assert!(
                        said[0].contains("这些文件你在写回过程中改过，保留了你的内容：sub/a.txt、z.txt。")
                            && said[0].contains("写回之前的那份还在：")
                            && !said[0].contains("有的文件可能已经写进去了"),
                        "unexpected wording for ci-case0-link: {}",
                        said[0]
                    );
                    println!("ci-case0-link (rename, code=2) after-fix: {}", said[0]);
                }
            }
        }
    }

    // Also inject failure specifically on `rescued/` directory sync steps (leaving `journal::write` working until then).
    for (name, c) in combos.iter().filter(|(_, c)| c.tmp == Users) {
        for step in ["open the folder to sync it", "sync the folder"] {
            for code in [2i32, 5i32] {
                let fired = Rc::new(RefCell::new(false));
                let fired_in = fired.clone();
                let refuse = move |what: &'static str, at: &Path| {
                    if what == step && at.file_name().is_some_and(|n| n == "rescued") {
                        *fired_in.borrow_mut() = true;
                        Some(code)
                    } else {
                        None
                    }
                };
                forget();
                let (found, said) = refusing_code(refuse, || bench.run(c));
                runs += 1;
                if *fired.borrow() {
                    hit_rescued += 1;
                }
                let all_ok_files = all_already_back_or_users(&bench, c);
                let bad: Vec<&String> = found
                    .iter()
                    .filter(|one| {
                        if *fired.borrow() && one.starts_with("still open, with the folder") {
                            return false;
                        }
                        if *fired.borrow() && all_ok_files && one.starts_with("I2: nobody says what is not back") {
                            return false;
                        }
                        true
                    })
                    .collect();
                if !bad.is_empty() {
                    wrong.push(format!("{name} (rescued/{step}, code={code}): {bad:?}\n  said: {said:?}"));
                }
            }
        }
    }

    println!("recovery journal-write fault test: {} combos, {} runs, {} rescued hits", combos.len(), runs, hit_rescued);
    assert!(
        wrong.is_empty(),
        "{} of {} runs failed (showing first 10):\n{}",
        wrong.len(),
        runs,
        wrong.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
    );
    let expected: HashSet<(&str, i32)> = WRITE.into_iter().flat_map(|s| [(s, 2), (s, 5)]).collect();
    assert_eq!(hit_steps, expected, "every journal write step must be exercised for both ENOENT(2) and EIO(5)");
    assert!(hit_rescued > 0, "rescued/ dir sync steps must be exercised");
}
