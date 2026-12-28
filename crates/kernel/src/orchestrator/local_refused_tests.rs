//! A write-back or an undo whose last steps the disk refuses, in whole runs: the end of the journal is written and
//! not confirmed, the journal cannot be filed, or cannot be read. Whatever was refused, and whenever:
//!
//! - once a file of the user holds the member's content, the run leads to a record with the old one, and the undo
//!   brings every byte back;
//! - every sentence is so, held against what the folder has;
//! - every file is the old one or the member's, and what the user did after the write-back stays.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::delivery;
use super::local_publish_tests::{RUN, contents, three};
use super::local_run_tests::Fixture;
use super::local_settle_tests::{cut, held};
use crate::local::evidence_tests::{Refusal, refuse_everywhere};
use crate::local::writeback::{CrashPoint, TestHooks};

type Files = Vec<(String, Vec<u8>)>;

const SYNC: &str = "open the folder to sync it";
const FILE: &str = "file the journal";
const READ: &str = "read the journal";
const EVER: usize = usize::MAX;

/// What is refused, once or for as long as it lasts. All the steps, one by one and in pairs, are for `small_model_fault_tests`: a
/// whole run takes seconds.
const REFUSED: [&[(&str, usize)]; 7] = [
    &[(SYNC, 1)],
    &[(SYNC, EVER)],
    &[(FILE, EVER)],
    &[(SYNC, 1), (FILE, EVER)],
    &[(SYNC, EVER), (FILE, EVER)],
    &[(READ, 1)],
    &[(READ, EVER)],
];

/// When it is refused.
#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    First,
    /// The click after one that stopped in the middle.
    Again,
    /// The start after that.
    Start,
    Undo,
    UndoAgain,
    UndoStart,
}

impl When {
    fn undoing(self) -> bool {
        matches!(self, When::Undo | When::UndoAgain | When::UndoStart)
    }
}

impl Fixture {
    pub(super) fn base(&self) -> PathBuf {
        self.mirror.parent().unwrap().to_path_buf()
    }

    fn refuse(&self, steps: &[(&'static str, usize)]) {
        let steps: Vec<Refusal> = steps.iter().map(|&(step, times)| Refusal { step, times }).collect();
        refuse_everywhere(&self.base().file_name().unwrap().to_string_lossy(), &steps);
    }

    /// How many system messages the session has.
    async fn told_so_far(&self) -> Vec<String> {
        let sid = self.session.clone();
        let all = self.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
        all.iter().filter_map(|m| m["content"].as_str().map(str::to_string)).collect()
    }

    /// The journal of `id`, wherever it is.
    fn record(&self, id: &str) -> Option<(PathBuf, Value)> {
        let dirs = ["journal", "history"].map(|dir| self.base().join(dir).join(id));
        dirs.into_iter()
            .find_map(|dir| Some((dir.clone(), serde_json::from_slice(&std::fs::read(dir.join("journal.json")).ok()?).unwrap())))
    }
}

/// What the words may not say of a folder like this one, and what they have to.
struct Judge<'a> {
    label: String,
    before: &'a Files,
    after: &'a Files,
    wrong: Vec<String>,
}

impl Judge<'_> {
    /// Holds the run and all that was `told` against the folder. `refused`: what is still refused.
    async fn holds(&mut self, step: &str, f: &Fixture, told: &[String], undoing: bool, refused: &[(&str, usize)]) {
        let (now, run) = (contents(&f.user), f.run(RUN).await.unwrap());
        let record = &run["writeBack"];
        let (is_new, is_old) = (now == *self.after, now == *self.before);
        let mut found = Vec::new();
        if !is_new && !is_old {
            found.push(format!("the folder is neither: {:?}", now.iter().map(|(rel, _)| rel).collect::<Vec<_>>()));
        }
        // The way back.
        if is_new {
            let id = record["id"].as_str().unwrap_or_default();
            match f.record(id) {
                None => found.push(format!("the run does not lead to its record: “{id}”")),
                Some((dir, journal)) => {
                    for op in journal["ops"].as_array().unwrap().iter().filter_map(|op| op["pre"].as_str()) {
                        if !dir.join(op).is_file() {
                            found.push(format!("{op} is gone"));
                        }
                    }
                }
            }
        }
        let mut said: Vec<String> = told.to_vec();
        said.extend([&record["message"], &record["undo"]["message"]].into_iter().filter_map(|m| m.as_str().map(str::to_string)));
        let sure = !refused.contains(&(SYNC, EVER));
        for said in &said {
            let mut never: Vec<&str> = vec!["没有需要写的", "还没恢复", "还没开始写", "没有做完", "还没收拾完", "已经过期"];
            // It may be so, for all that anybody can read.
            if !said.contains("读不出来") {
                never.push("写了一半");
            }
            if undoing && is_old {
                never.extend(["没有文件需要恢复", "没有恢复文件", "没有撤销", "保持原样"]);
            } else if is_new && !undoing {
                never.extend(["没有写回", "保持原样", "内容都恢复"]);
            }
            if !is_new && !undoing || !sure && !undoing {
                never.push("已写回你的文件夹");
            }
            if !is_old || !sure {
                never.push("已撤销这次写回");
            }
            for never in never {
                if said.contains(never) {
                    found.push(format!("“{never}” is not so: {said}"));
                }
            }
            for place in said.split(['“', '”']).map(PathBuf::from).filter(|place| place.is_absolute()) {
                if !place.exists() {
                    found.push(format!("{} is not there: {said}", place.display()));
                }
            }
        }
        if record["state"] == "written" && (!undoing && !(is_new && sure)) {
            found.push("the record says that it is written".into());
        }
        if record["undo"]["state"] == "undone" && !(is_old && sure) {
            found.push("the record says that it is undone".into());
        }
        // While a journal can be neither read nor confirmed, that is what they are told, and in all other cases it is done.
        let done = if undoing { record["undo"]["state"] == "undone" } else { record["state"] == "written" };
        let open = said.iter().any(|said| said.contains("没能确认这个结果已经存稳") || said.contains("读不出来"));
        // An undo that has not begun: there is nothing to say by itself.
        let nothing = undoing && is_new && record["undo"].is_null() && told.is_empty();
        if !done && !open && !nothing {
            found.push(format!("nobody says what is the matter: {said:?}"));
        }
        if !done && refused.iter().all(|(what, times)| *what == FILE || *times == 1 && *what == SYNC) {
            found.push("only that would not have kept it from being done".into());
        }
        self.wrong.extend(found.into_iter().map(|one| format!("{}, {step}: {one}", self.label)));
    }
}

/// One click or start, with all that the user is told by it.
async fn act(f: &Fixture, when: When, refused: &[(&'static str, usize)]) -> Vec<String> {
    let before = f.told_so_far().await.len();
    f.refuse(refused);
    let answer = match when {
        When::First | When::Again => f.click("publish").await.map_err(|e| e.message),
        When::Undo | When::UndoAgain => f.undo().await,
        When::Start | When::UndoStart => {
            f.restart().await;
            Ok(json!({}))
        }
    };
    f.refuse(&[]);
    let mut told = f.told_so_far().await.split_off(before);
    told.extend(answer.err());
    told
}

/// The program stopped with every file done, and the end of the journal not written.
async fn stop_halfway(f: &Fixture, when: When, point: CrashPoint) {
    f.faults(cut(point));
    match when {
        When::Again => drop(f.click("publish").await.unwrap_err()),
        When::Start => {
            f.click("publish").await.unwrap_err();
            f.store(|run| {
                run["phase"] = json!("PUBLISHING");
                run["settled"] = json!(false);
                run["writeBack"]["state"] = json!("writing");
            })
            .await;
        }
        When::UndoAgain | When::UndoStart => drop(f.undo().await.unwrap_err()),
        When::First | When::Undo => {}
    }
    f.faults(TestHooks::default());
}

/// The files the member left, and those from before.
async fn delivered(label: &str) -> (Fixture, Files, Files) {
    let f = Fixture::new(label).await;
    let before = contents(&f.user);
    f.delivered(three).await;
    let mut after: Files =
        vec![("新/里/页.txt".into(), "新页\n".as_bytes().to_vec()), ("说明.txt".into(), "成员写的\r\n".as_bytes().to_vec())];
    after.sort();
    (f, before, after)
}

/// Everything that is refused, at `when`; then once more, and then the disk is well again and the user goes on as
/// they were told.
async fn whatever_is_refused(when: When) {
    let mut wrong = Vec::new();
    for (n, refused) in REFUSED.into_iter().enumerate() {
        let (f, before, after) = delivered(&format!("lm3-{when:?}-{n}")).await;
        let mut judge = Judge { label: format!("{when:?} with {refused:?}"), before: &before, after: &after, wrong: Vec::new() };
        if when.undoing() {
            f.click("publish").await.unwrap();
        }
        stop_halfway(&f, when, if n % 2 == 0 { CrashPoint::BeforeFinish } else { CrashPoint::AfterOp(1) }).await;
        let told = act(&f, when, refused).await;
        judge.holds("at once", &f, &told, when.undoing(), refused).await;
        let done = |run: &Value| {
            if when.undoing() { run["writeBack"]["undo"]["state"] == "undone" } else { run["phase"] == "PUBLISHED" }
        };
        let click = if when.undoing() { When::UndoAgain } else { When::Again };
        // Once more while it lasts, and a start.
        for next in [click, When::Start] {
            if !done(&f.run(RUN).await.unwrap()) {
                let told = act(&f, next, refused).await;
                judge.holds("once more", &f, &told, when.undoing(), refused).await;
            }
        }
        if !done(&f.run(RUN).await.unwrap()) {
            let told = act(&f, click, &[]).await;
            judge.holds("with the disk well", &f, &told, when.undoing(), &[]).await;
        }
        f.restart().await;
        judge.holds("after a start", &f, &[], when.undoing(), &[]).await;
        assert_eq!(f.open_journals(), 0, "{}: a journal was not filed", judge.label);
        if !when.undoing() {
            let run = f.run(RUN).await.unwrap();
            if delivery::live(&run).await["writeBack"]["undoAvailable"] != true {
                judge.wrong.push(format!("{}: no undo is offered: {}", judge.label, run["writeBack"]));
            }
            if let Err(why) = f.undo().await {
                judge.wrong.push(format!("{}: it cannot be undone: {why}", judge.label));
            }
        }
        if contents(&f.user) != before {
            judge.wrong.push(format!("{}: the undo did not bring everything back", judge.label));
        }
        wrong.extend(judge.wrong);
        f.finished().await;
    }
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_the_first_click_the_way_back_stays() {
    whatever_is_refused(When::First).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_the_click_after_a_stop_the_way_back_stays() {
    whatever_is_refused(When::Again).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_a_start_the_way_back_stays() {
    whatever_is_refused(When::Start).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_an_undo_it_is_told_as_it_is() {
    whatever_is_refused(When::Undo).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_the_undo_after_a_stop_it_is_told_as_it_is() {
    whatever_is_refused(When::UndoAgain).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_refused_at_a_start_that_carries_an_undo_on_it_is_told_as_it_is() {
    whatever_is_refused(When::UndoStart).await;
}

// The journal could not be filed, and stays so: the undo works from where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_that_cannot_be_filed_can_be_undone_all_the_same() {
    let (f, before, after) = delivered("lm3-unfiled").await;
    let refused = &[(FILE, EVER)];
    act(&f, When::First, refused).await;
    assert_eq!((contents(&f.user), f.open_journals()), (after, 1));
    let run = f.run(RUN).await.unwrap();
    assert_eq!(delivery::live(&run).await["writeBack"]["undoAvailable"], true, "{run}");
    assert_eq!(act(&f, When::Undo, refused).await.len(), 1);
    assert_eq!((contents(&f.user), f.open_journals()), (before, 2));
    let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
    assert!(undo["message"].as_str().unwrap().contains("3 个文件恢复成写回之前的内容"), "{undo}");
    f.finished().await;
}

/// The power goes, and the end of the journal `id` with it: it has the name it had before, with what was in it.
fn lose_the_end(f: &Fixture, id: &str, open: &[u8]) {
    let dir = f.base().join("journal").join(id);
    if !dir.exists() {
        std::fs::rename(f.base().join("history").join(id), &dir).unwrap();
    }
    std::fs::write(dir.join("journal.json"), open).unwrap();
}

/// The journal as it was with every file done, and its end not written.
fn open_journal(f: &Fixture, id: &str) -> Vec<u8> {
    std::fs::read(f.base().join("journal").join(id).join("journal.json")).unwrap()
}

fn id_of(run: &Value, undoing: bool) -> String {
    let record = &run["writeBack"];
    (if undoing { &record["undo"]["id"] } else { &record["id"] }).as_str().unwrap().to_string()
}

const EDITED: &str = "用户后来改的\r\n";

// Nobody was told that it is done, so what the start makes of it is news, and true: with the user's own edit the
// rest gives way, without it goes on.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_that_was_not_sure_and_is_lost_was_never_told_as_done() {
    for (undoing, edited) in [(false, false), (false, true), (true, false), (true, true)] {
        let label = format!("undoing {undoing}, edited {edited}");
        let (f, before, after) = delivered(&format!("lm3-cut-{undoing}-{edited}")).await;
        let when = if undoing { When::UndoAgain } else { When::Again };
        if undoing {
            f.click("publish").await.unwrap();
        }
        stop_halfway(&f, when, CrashPoint::BeforeFinish).await;
        let id = id_of(&f.run(RUN).await.unwrap(), undoing);
        let open = open_journal(&f, &id);
        let told = act(&f, when, &[(SYNC, EVER)]).await;
        assert!(told[0].contains("没能确认这个结果已经存稳"), "{label}: {told:?}");
        lose_the_end(&f, &id, &open);
        if edited {
            std::fs::write(f.user.join("说明.txt"), EDITED).unwrap();
        }
        f.restart().await;
        let (now, run) = (contents(&f.user), f.run(RUN).await.unwrap());
        let record = &run["writeBack"];
        let (from, to) = if undoing { (&after, &before) } else { (&before, &after) };
        if edited {
            let mut kept = from.clone();
            kept.iter_mut().find(|(rel, _)| rel == "说明.txt").unwrap().1 = EDITED.into();
            assert_eq!(now, kept, "{label}");
            assert_eq!(record["undo"]["state"], Value::Null, "{label}: {record}");
            assert_eq!(record["state"], if undoing { "written" } else { "restored" }, "{label}: {record}");
            assert!(record["message"].as_str().unwrap().contains("说明.txt"), "{label}: {record}");
        } else {
            assert_eq!(now, *to, "{label}");
            let done = if undoing { (&record["undo"]["state"], "undone") } else { (&record["state"], "written") };
            assert_eq!(done.0, done.1, "{label}: {record}");
        }
        f.finished().await;
    }
}

// It was told as done, and a disk that lied loses the end of the journal all the same: the program goes by what it
// has told, and touches nothing that the user may have changed since.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_told_as_done_is_never_done_again_or_taken_back_by_a_start() {
    for undoing in [false, true] {
        let (f, before, _) = delivered(&format!("lm3-lied-{undoing}")).await;
        stop_halfway(&f, When::Again, CrashPoint::BeforeFinish).await;
        let written = id_of(&f.run(RUN).await.unwrap(), false);
        let mut lost = vec![(written.clone(), open_journal(&f, &written))];
        f.click("publish").await.unwrap();
        if undoing {
            stop_halfway(&f, When::UndoAgain, CrashPoint::BeforeFinish).await;
            let id = id_of(&f.run(RUN).await.unwrap(), true);
            lost.push((id.clone(), open_journal(&f, &id)));
            f.undo().await.unwrap();
        }
        for (id, open) in &lost {
            lose_the_end(&f, id, open);
        }
        std::fs::write(f.user.join("说明.txt"), EDITED).unwrap();
        let (now, told) = (contents(&f.user), f.run(RUN).await.unwrap()["writeBack"].clone());
        f.restart().await;
        assert_eq!(contents(&f.user), now, "{undoing}: a start changed files of the user");
        assert_eq!(f.run(RUN).await.unwrap()["writeBack"], told, "{undoing}");
        assert_eq!(f.open_journals(), 0, "{undoing}");
        if !undoing {
            f.undo().await.unwrap();
            let mut kept = before;
            kept.iter_mut().find(|(rel, _)| rel == "说明.txt").unwrap().1 = EDITED.into();
            assert_eq!(contents(&f.user), kept);
        }
        f.finished().await;
    }
}

// What stopped is another write-back or undo: this run keeps its own record, and with it the undo.
#[tokio::test(flavor = "multi_thread")]
async fn another_journal_that_is_stuck_takes_no_record_from_a_run() {
    let (f, before, after) = delivered("lm3-other").await;
    stop_halfway(&f, When::Again, CrashPoint::BeforeFinish).await;
    let id = id_of(&f.run(RUN).await.unwrap(), false);
    // One of no run that is left, whose files are held.
    let other = f.base().join("journal").join("wb-other");
    std::fs::create_dir_all(other.join("pre")).unwrap();
    for blob in std::fs::read_dir(f.base().join("journal").join(&id).join("pre")).unwrap() {
        let blob = blob.unwrap();
        std::fs::copy(blob.path(), other.join("pre").join(blob.file_name())).unwrap();
    }
    let mut journal: Value = serde_json::from_slice(&open_journal(&f, &id)).unwrap();
    journal["id"] = json!("wb-other");
    let mut op = journal["ops"].as_array().unwrap().iter().find(|op| op["kind"] == "delete").unwrap().clone();
    op["path"] = json!("别人的.txt");
    journal["ops"] = json!([op]);
    journal["plannedDirs"] = json!([]);
    journal["createdDirs"] = json!([]);
    journal["state"] = json!("rollingBack");
    std::fs::write(other.join("journal.json"), serde_json::to_vec(&journal).unwrap()).unwrap();
    f.faults(held());
    let refused = f.click("publish").await.unwrap_err().message;
    f.faults(TestHooks::default());
    assert!(refused.contains("停在半路") && refused.contains("别人的.txt"), "{refused}");
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["writeBack"]["id"], &run["writeBack"]["state"]), (&json!(id), &json!("written")), "{run}");
    assert_eq!(contents(&f.user), after);
    std::fs::remove_dir_all(&other).unwrap();
    f.click("publish").await.unwrap();
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

// The user ends the run, or deletes the project, while the end is not sure.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_end_is_not_sure_waits_and_then_ends_with_its_undo() {
    let (f, before, after) = delivered("lm3-end").await;
    act(&f, When::First, &[(SYNC, EVER)]).await;
    let shown = f.preview().await["writeBack"].clone();
    assert_eq!((&shown["state"], &shown["unconfirmed"], shown.get("endedAs")), (&json!("unfinished"), &json!(true), None), "{shown}");
    f.refuse(&[(SYNC, EVER)]);
    let refused = f.click("end").await.unwrap_err().message;
    assert!(refused.contains("现在还不能结束这一轮") && refused.contains("没能确认"), "{refused}");
    assert!(!refused.contains("写到一半"), "{refused}");
    f.refuse(&[]);
    f.click("end").await.unwrap();
    assert_eq!(contents(&f.user), after);
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["writeBack"]["state"]), (&json!("ENDED"), &json!("written")), "{run}");
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}
