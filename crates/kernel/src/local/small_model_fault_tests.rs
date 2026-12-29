//! The end of a write-back is on the disk, under the name of its journal, and then something fails: each step
//! that can, alone and with each one after it. What the user is told has to be so all the same.

use std::cell::RefCell;
use std::rc::Rc;

use super::super::evidence_tests::{end_written, refusing};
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
        "wb-model/journal.json.tmp ",
        "wb-model/pre/0 ",
        "  Prepared, outcome None: sub/a.txt Modify Pending",
    ] {
        assert!(text.contains(words), "{words} is not in\n{text}");
    }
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
                let new = fs::read(at.join(format!("{}.tmp", journal::JOURNAL_FILE))).ok();
                now == step && new.and_then(|raw| serde_json::from_slice::<Journal>(&raw).ok()).is_some_and(|new| !new.is_open())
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
