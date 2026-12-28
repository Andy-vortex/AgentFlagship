//! An undo that stopped in the middle and whose journal nobody can read (`local/lost.rs`), in whole runs: every
//! file is the old one, the member's, or named with the place of what it was; nothing is said to be the user's
//! doing that the program did; and nothing starts from the folder until that is settled.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::complexity::{Assessment, Level};
use super::dispatch::{DispatchOptions, dispatch};
use super::local_publish_tests::{RUN, contents, three};
use super::local_run_tests::{Fixture, proposal, task};
use super::local_settle_tests::cut;
use super::plans::propose;
use super::{delivery, intent, mention, recovery_ops};
use crate::local::evidence_tests::{Refusal, refuse_everywhere};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{routes, work};
use crate::repo;

type Files = Vec<(String, Vec<u8>)>;

const MEMBER: &str = "成员写的\n";
const THEIRS: &str = "用户自己写的\n";
const UNKNOWN: &str = "上次撤销的记录现在读不出来，没法确认撤到了哪一步";
const GOAL: &str = "改说明";

/// What a member does who only changes files: each of them is moved aside by an undo.
fn both(candidate: &Path) {
    for name in ["别的.txt", "说明.txt"] {
        std::fs::write(candidate.join(name), format!("{name} {MEMBER}")).unwrap();
    }
}

fn is_ours(rel: &str) -> bool {
    rel.rsplit('/').next().unwrap().starts_with(".agentoffice-")
}

/// The files of the user, and those of the program next to them.
fn folder(f: &Fixture) -> (Files, Files) {
    contents(&f.user).into_iter().partition(|(rel, _)| !is_ours(rel))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// What is wrong with the journal of the undo.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Harm {
    Half,
    Empty,
    /// Of a version this program does not know.
    Newer,
    Zeros,
    NoJournal,
    NoFolder,
}

const HARMS: [Harm; 6] = [Harm::Half, Harm::Empty, Harm::Newer, Harm::Zeros, Harm::NoJournal, Harm::NoFolder];

impl Fixture {
    fn journal_dir(&self, id: &str) -> PathBuf {
        ["journal", "history"].map(|dir| self.base().join(dir).join(id)).into_iter().find(|dir| dir.is_dir()).unwrap()
    }

    async fn write_back(&self) -> Value {
        self.run(RUN).await.unwrap()["writeBack"].clone()
    }

    async fn undo_id(&self) -> String {
        self.write_back().await["undo"]["id"].as_str().unwrap().to_string()
    }

    async fn undo_message(&self) -> String {
        self.write_back().await["undo"]["message"].as_str().unwrap_or_default().to_string()
    }

    /// An undo that stops at `point`. Returns its id.
    async fn undo_stops(&self, point: CrashPoint) -> String {
        self.undo_may_stop(point).await.expect("it did not get to that point")
    }

    /// The same; `None`: it does not come past there.
    async fn undo_may_stop(&self, point: CrashPoint) -> Option<String> {
        self.faults(cut(point));
        let answer = self.undo().await;
        self.faults(TestHooks::default());
        if answer.is_ok() { None } else { Some(self.undo_id().await) }
    }

    fn harm(&self, id: &str, how: Harm) {
        let dir = self.journal_dir(id);
        let at = dir.join("journal.json");
        let whole = std::fs::read(&at).unwrap();
        match how {
            Harm::Half => std::fs::write(&at, &whole[..whole.len() / 2]).unwrap(),
            Harm::Empty => std::fs::write(&at, b"").unwrap(),
            Harm::Newer => {
                let mut journal: Value = serde_json::from_slice(&whole).unwrap();
                journal["version"] = json!(99);
                std::fs::write(&at, serde_json::to_vec(&journal).unwrap()).unwrap();
            }
            Harm::Zeros => std::fs::write(&at, vec![0; whole.len()]).unwrap(),
            Harm::NoJournal => std::fs::remove_file(&at).unwrap(),
            Harm::NoFolder => std::fs::remove_dir_all(&dir).unwrap(),
        }
    }

    /// The user keeps the folder as it is, as the UI has them do it.
    async fn keep(&self) -> Result<Value, String> {
        let run = self.run(RUN).await.unwrap();
        let input =
            json!({"revision": run["revision"], "writeBackId": run["writeBack"]["id"], "leaveUndo": run["writeBack"]["undo"]["id"]});
        recovery_ops::undo_write_back(&self.state, &self.session, RUN, &input).await
    }

    async fn new_plan(&self, plan: &str) -> Result<(), String> {
        self.card(plan, json!({})).await;
        self.approve(plan).await
    }

    /// The backup of the write-back that has the content of `rel` from before.
    async fn backup(&self, rel: &str) -> PathBuf {
        let dir = self.journal_dir(self.write_back().await["id"].as_str().unwrap());
        let journal: Value = serde_json::from_slice(&std::fs::read(dir.join("journal.json")).unwrap()).unwrap();
        let op = journal["ops"].as_array().unwrap().iter().find(|op| op["path"] == rel).unwrap().clone();
        op["pre"].as_str().unwrap().split('/').fold(dir, |at, part| at.join(part))
    }
}

/// What is wrong with `said`, held against the folder. `named`: files that need not be old or the member's.
fn untrue(f: &Fixture, before: &Files, after: &Files, said: &str, named: &[&str]) -> Vec<String> {
    let mut wrong = Vec::new();
    let (now, _) = folder(f);
    for (rel, old) in before {
        let (is, new) = (now.iter().find(|(r, _)| r == rel), after.iter().find(|(r, _)| r == rel));
        let known = is.is_some_and(|(_, bytes)| bytes == old || new.is_some_and(|(_, new)| new == bytes));
        if !known && !named.contains(&rel.as_str()) && !(is.is_none() && new.is_none()) {
            wrong.push(format!("{rel} is neither, and nobody expects that"));
        }
        // Not there, and not by the member: its name and the place of the old content are told.
        if is.is_none() && new.is_some() && !said.contains(rel) {
            wrong.push(format!("{rel} is not there and not named: {said}"));
        }
    }
    for place in said.split(['“', '”']).map(PathBuf::from).filter(|place| place.is_absolute()) {
        if !place.exists() {
            wrong.push(format!("{} is not there: {said}", place.display()));
        }
    }
    if said.contains("已经过期") {
        wrong.push(format!("nothing has expired: {said}"));
    }
    if named.is_empty() && said.contains("你后来") {
        wrong.push(format!("the user did nothing: {said}"));
    }
    wrong
}

/// How the user, or the program, comes upon it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    Click,
    Start,
    Plan,
}

/// Both files, every point an undo of them goes past, and every way on, with one fixture: a cell begins with the
/// folder, the journals and the run as the write-back left them.
async fn every_stop_with(harm: Harm) {
    let points = [
        CrashPoint::AfterJournal,
        CrashPoint::AfterStaged(0),
        CrashPoint::AfterMovedAside(0),
        CrashPoint::AfterPlaced(0),
        CrashPoint::AfterOp(0),
        CrashPoint::AfterStaged(1),
        CrashPoint::AfterMovedAside(1),
        CrashPoint::AfterPlaced(1),
        CrashPoint::AfterOp(1),
        CrashPoint::BeforeFinish,
    ];
    let f = Fixture::new(&format!("lm3r-{harm:?}")).await;
    let before = contents(&f.user);
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let (after, run) = (contents(&f.user), f.run(RUN).await.unwrap());
    let saved = crate::util::test_dir("lm3r-saved");
    copy(&f.base().join("history"), &saved.join("history"));
    let (mut wrong, mut cells, mut aside) = (Vec::new(), 0, 0);
    for point in points {
        for then in [Then::Click, Then::Start, Then::Plan] {
            let label = format!("{harm:?} {point:?} {then:?}");
            for (rel, _) in contents(&f.user) {
                std::fs::remove_file(f.user.join(rel)).unwrap();
            }
            for (rel, bytes) in &after {
                std::fs::write(f.user.join(rel), bytes).unwrap();
            }
            for dir in ["journal", "history"] {
                let _ = std::fs::remove_dir_all(f.base().join(dir));
            }
            copy(&saved.join("history"), &f.base().join("history"));
            f.store(|now| now["writeBack"] = run["writeBack"].clone()).await;

            let id = f.undo_stops(point).await;
            f.harm(&id, harm);
            let (files, _) = folder(&f);
            aside += usize::from(files.len() < before.len());
            let mut bad = Vec::new();
            match then {
                Then::Click => {}
                Then::Start => f.restart().await,
                Then::Plan => {
                    let answer = f.new_plan(&format!("plan_{point:?}")).await;
                    match (&answer, harm) {
                        // Without a trace of the undo there is nothing to go by but the folder itself.
                        (_, Harm::NoFolder) => {}
                        (Err(why), _) if why.contains(UNKNOWN) && why.contains(GOAL) => {}
                        _ => bad.push(format!("a plan came to {answer:?}")),
                    }
                    if harm == Harm::NoFolder && answer.is_ok() {
                        // Its run would keep the next cells from an undo.
                        f.leave(&format!("plan_{point:?}"), json!({"phase": "ENDED", "settled": true})).await;
                    }
                }
            }
            if folder(&f).0 != files {
                bad.push("the folder was changed by a look at it".into());
            }
            if harm != Harm::NoFolder {
                let undo = f.write_back().await["undo"].clone();
                if undo["state"] != "writing" || undo["id"] != json!(id) {
                    bad.push(format!("the undo is not open any more: {undo}"));
                }
            }
            let answer = f.undo().await;
            let undo = f.write_back().await["undo"].clone();
            let said = format!("{} {}", undo["message"].as_str().unwrap_or_default(), answer.as_ref().err().map_or("", |e| e));
            bad.extend(untrue(&f, &before, &after, &said, &[]));
            let (now, ours) = folder(&f);
            if now != before || undo["state"] != "undone" || answer.is_err() {
                bad.push(format!("it was not undone: {answer:?} {undo}"));
            }
            for (rel, _) in ours {
                if !said.contains(&rel) {
                    bad.push(format!("{rel} is left there and nobody says so: {said}"));
                }
            }
            for rel in before.iter().map(|(rel, _)| rel).filter(|rel| !files.iter().any(|(there, _)| there == *rel)) {
                if !said.contains(&format!("已经用备份放回来了：{rel}。")) {
                    bad.push(format!("{rel} was put back without a word: {said}"));
                }
            }
            if undo.get("insteadOf").is_some()
                && delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"]["undo"].get("insteadOf").is_some()
            {
                bad.push("the UI is told what it has no use for".into());
            }
            cells += 1;
            wrong.extend(bad.into_iter().map(|one| format!("{label}: {one}")));
        }
    }
    assert!(wrong.is_empty(), "{} wrong in {cells} cells:\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!((cells, aside), (30, 6), "the stops are not where they were");
    // Undone, it is known again what the folder has.
    f.new_plan("plan_after").await.unwrap();
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_written_record_of_an_undo_loses_no_file() {
    every_stop_with(HARMS[0]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_record_of_an_undo_loses_no_file() {
    every_stop_with(HARMS[1]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_of_an_undo_by_a_newer_program_loses_no_file() {
    every_stop_with(HARMS[2]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_of_an_undo_full_of_zeros_loses_no_file() {
    every_stop_with(HARMS[3]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_of_an_undo_without_its_journal_loses_no_file() {
    every_stop_with(HARMS[4]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_left_no_record_at_all_loses_no_file() {
    every_stop_with(HARMS[5]).await;
}

/// `three` or `both` written back, an undo of it cut off at `point`, and its journal harmed. With the files before
/// and after the write-back.
async fn lost(label: &str, edit: fn(&Path), point: CrashPoint) -> (Fixture, Files, Files) {
    let f = Fixture::new(label).await;
    let before = contents(&f.user);
    f.delivered(edit).await;
    f.click("publish").await.unwrap();
    let after = contents(&f.user);
    let id = f.undo_stops(point).await;
    f.harm(&id, Harm::Half);
    (f, before, after)
}

fn with(files: &Files, rel: &str, text: &str) -> Files {
    let mut files = files.clone();
    files.iter_mut().find(|(r, _)| r == rel).unwrap().1 = text.into();
    files
}

// One file changed, one new and one deleted: what an undo does to each of them is another thing.
#[tokio::test(flavor = "multi_thread")]
async fn files_that_the_member_made_or_deleted_come_back_too() {
    let mut stops = 0;
    for k in 0..3 {
        for point in [CrashPoint::AfterMovedAside(k), CrashPoint::AfterPlaced(k), CrashPoint::AfterOp(k)] {
            let f = Fixture::new("lm3r-three").await;
            let before = contents(&f.user);
            f.delivered(three).await;
            f.click("publish").await.unwrap();
            let after = contents(&f.user);
            if let Some(id) = f.undo_may_stop(point).await {
                stops += 1;
                f.harm(&id, Harm::Half);
                f.restart().await;
                f.undo().await.unwrap();
            }
            let said = f.undo_message().await;
            assert_eq!(folder(&f).0, before, "{point:?}: {said}");
            assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new(), "{point:?}");
            f.finished().await;
        }
    }
    // The new one has nothing to put there, the deleted one nothing to move away.
    assert_eq!(stops, 7);
}

// What is there now is the user's: never written over, and named, with the place of what it was.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_did_meanwhile_is_never_written_over() {
    for name in ["别的.txt", "说明.txt"] {
        // The first is where the undo had moved a file away, the other where it had not been yet.
        let (f, before, after) = lost("lm3r-theirs", both, CrashPoint::AfterMovedAside(0)).await;
        std::fs::write(f.user.join(name), THEIRS).unwrap();
        f.undo().await.unwrap();
        let said = f.undo_message().await;
        assert_eq!(folder(&f).0, with(&before, name, THEIRS), "{said}");
        assert_eq!(untrue(&f, &before, &after, &said, &[name]), Vec::<String>::new());
        assert!(said.contains(&format!("这些文件你后来又改过，没有动：{name}。")), "{said}");
        assert!(said.contains(&format!("“{name}”的在“{}”", f.backup(name).await.display())), "{said}");
        assert_eq!(f.write_back().await["undo"]["kept"], json!([name]));
        f.finished().await;
    }
    // The lost undo had done the other one: that is all there is to do, and it is over.
    let (f, before, after) = lost("lm3r-theirs-rest", both, CrashPoint::AfterOp(0)).await;
    std::fs::write(f.user.join("说明.txt"), THEIRS).unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f).0, with(&before, "说明.txt", THEIRS), "{said}");
    assert_eq!(untrue(&f, &before, &after, &said, &["说明.txt"]), Vec::<String>::new());
    assert!(said.contains("没有恢复文件。") && said.contains("其余的文件已经是写回之前的内容。"), "{said}");
    assert_eq!(f.write_back().await["undo"]["state"], "undone");
    f.finished().await;
    // Both: there is nothing left to undo, and nothing is unknown any more.
    let (f, _, _) = lost("lm3r-theirs-both", both, CrashPoint::AfterMovedAside(0)).await;
    for name in ["别的.txt", "说明.txt"] {
        std::fs::write(f.user.join(name), THEIRS).unwrap();
    }
    let (now, _) = folder(&f);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("你后来都改过") && said.contains(&f.backup("别的.txt").await.display().to_string()), "{said}");
    assert_eq!((folder(&f).0, &f.write_back().await["undo"]), (now, &Value::Null));
    f.new_plan("plan_b").await.unwrap();
    f.finished().await;
}

// The user did delete it. Nobody can know that here, so it comes back, and they are told what to do about it. With
// a record that says what the undo did, it is theirs, and stays away.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_user_deleted_comes_back_only_when_nobody_can_tell() {
    let (f, before, _) = lost("lm3r-deleted", both, CrashPoint::AfterJournal).await;
    std::fs::remove_file(f.user.join("说明.txt")).unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f).0, before);
    assert!(said.contains("已经用备份放回来了：说明.txt。如果是你自己删的，可以再删一次。"), "{said}");
    f.finished().await;

    let f = Fixture::new("lm3r-deleted-known").await;
    let before = contents(&f.user);
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    std::fs::remove_file(f.user.join("说明.txt")).unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f).0, before[..1], "{said}");
    assert!(said.contains("这些文件你后来又改过，没有动：说明.txt。") && !said.contains("放回来了"), "{said}");
    f.finished().await;
}

// The backup of the write-back is damaged as well: the undo had staged the same content, and has it next to the file.
#[tokio::test(flavor = "multi_thread")]
async fn any_copy_that_is_whole_will_do() {
    for only_beside in [false, true] {
        let (f, before, after) = lost("lm3r-copies", both, CrashPoint::AfterMovedAside(0)).await;
        std::fs::write(f.backup("别的.txt").await, b"broken").unwrap();
        if only_beside {
            std::fs::remove_dir_all(f.journal_dir(&f.undo_id().await).join("new")).unwrap();
        }
        f.undo().await.unwrap();
        let said = f.undo_message().await;
        assert_eq!(folder(&f).0, before, "{only_beside}: {said}");
        assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new());
        f.finished().await;
    }
}

/// No copy of the old content of the file that the undo had moved away is left. Returns that content.
async fn no_copy(f: &Fixture) -> Vec<u8> {
    let at = f.backup("别的.txt").await;
    let whole = std::fs::read(&at).unwrap();
    std::fs::write(at, b"broken").unwrap();
    std::fs::remove_dir_all(f.journal_dir(&f.undo_id().await).join("new")).unwrap();
    for (rel, _) in folder(f).1.iter().filter(|(rel, _)| rel.ends_with(".tmp")) {
        std::fs::remove_file(f.user.join(rel)).unwrap();
    }
    whole
}

// Nothing can put it back: the undo is not over, says what is where, and can be tried again. The folder is only gone
// on from when the user has said so, and even then the undo is still there.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_put_back_stays_open_until_the_user_decides() {
    let (f, before, _) = lost("lm3r-nowhere", both, CrashPoint::AfterMovedAside(0)).await;
    let whole = no_copy(&f).await;
    let was = contents(&f.user);
    assert!(f.keep().await.unwrap_err().contains("状态已变化"), "kept before anybody was told what there is");
    for again in 0..2 {
        let said = f.undo().await.unwrap_err();
        assert!(said.contains("别的.txt") && !said.contains("你后来"), "{said}");
        let undo = f.write_back().await["undo"].clone();
        assert_eq!((&undo["state"], &undo["mayLeave"]), (&json!("writing"), &json!(true)), "{again}: {undo}");
        let said = undo["message"].as_str().unwrap();
        assert!(said.contains("这些文件现在不在原处：别的.txt。") && said.contains("原内容没有找到完好的一份"), "{said}");
        assert!(said.contains("这些文件现在是成员写的版本：说明.txt。"), "{said}");
        // The member's version is somewhere, and that is where they say it is.
        let at = said.split("成员版在“").nth(1).unwrap().split('”').next().unwrap();
        assert_eq!(std::fs::read(at).unwrap(), format!("别的.txt {MEMBER}").as_bytes(), "{said}");
        assert!(said.contains(&f.backup("说明.txt").await.display().to_string()), "{said}");
        assert_eq!(contents(&f.user), was, "{again}: the folder was changed");
        assert!(f.new_plan(&format!("plan_{again}")).await.unwrap_err().contains(UNKNOWN));
        let shown = delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"].clone();
        assert_eq!((&shown["undoAvailable"], &shown["undo"]["mayLeave"]), (&json!(true), &json!(true)), "{shown}");
        f.restart().await;
        assert_eq!(f.write_back().await["undo"], undo, "{again}: a start forgot what was told");
    }
    // Of another undo than the one they were shown.
    let run = f.run(RUN).await.unwrap();
    let input = json!({"revision": run["revision"], "writeBackId": run["writeBack"]["id"], "leaveUndo": "un-other"});
    recovery_ops::undo_write_back(&f.state, &f.session, RUN, &input).await.unwrap_err();
    f.keep().await.unwrap();
    let undo = f.write_back().await["undo"].clone();
    assert_eq!((&undo["left"], undo.get("mayLeave"), &undo["state"]), (&json!(true), None, &json!("writing")), "{undo}");
    let said = undo["message"].as_str().unwrap();
    assert!(said.contains("你已经确认") && said.contains("不在原处：别的.txt"), "{said}");
    assert_eq!((contents(&f.user), f.open_journals()), (was, 0));
    f.restart().await;
    f.new_plan("plan_on").await.unwrap();
    f.leave("plan_on", json!({"phase": "ENDED", "settled": true})).await;
    // The backup turns up again.
    std::fs::write(f.backup("别的.txt").await, whole).unwrap();
    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before);
    assert_eq!(f.write_back().await["undo"]["state"], "undone");
    f.finished().await;
}

// The user kept the folder, and the journal of that undo can be read again one day: nobody goes by it any more.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_left_is_never_carried_on() {
    let f = Fixture::new("lm3r-left").await;
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let id = f.undo_stops(CrashPoint::AfterOp(0)).await;
    let whole = std::fs::read(f.journal_dir(&id).join("journal.json")).unwrap();
    f.harm(&id, Harm::Half);
    for name in ["别的.txt", "说明.txt"] {
        std::fs::write(f.backup(name).await, b"broken").unwrap();
    }
    std::fs::remove_dir_all(f.journal_dir(&id).join("new")).unwrap();
    f.undo().await.unwrap_err();
    f.keep().await.unwrap();
    std::fs::write(f.journal_dir(&id).join("journal.json"), whole).unwrap();
    let was = contents(&f.user);
    f.restart().await;
    f.new_plan("plan_b").await.unwrap();
    assert_eq!(contents(&f.user), was);
    assert_eq!(f.write_back().await["undo"]["left"], true);
    f.finished().await;
}

// The record of the write-back is damaged too: nobody can list the files, but where the copies are can be said.
#[tokio::test(flavor = "multi_thread")]
async fn with_both_records_damaged_the_folders_of_the_copies_are_named() {
    for harm in [Harm::Half, Harm::NoJournal, Harm::NoFolder] {
        let (f, _, _) = lost("lm3r-both", both, CrashPoint::AfterMovedAside(0)).await;
        let was = contents(&f.user);
        f.harm(f.write_back().await["id"].as_str().unwrap(), harm);
        let answer = f.undo().await.unwrap_err();
        assert_eq!(answer.contains("已经过期"), harm == Harm::NoFolder, "{harm:?}: {answer}");
        let undo = f.write_back().await["undo"].clone();
        let said = undo["message"].as_str().unwrap();
        assert_eq!((&undo["state"], &undo["mayLeave"]), (&json!("writing"), &json!(true)), "{harm:?}: {undo}");
        let dir = f.journal_dir(&f.undo_id().await);
        assert!(said.contains(&dir.display().to_string()), "{harm:?}: {said}");
        let copies = std::fs::read_dir(dir.join("new")).unwrap().map(|e| std::fs::read(e.unwrap().path()).unwrap());
        assert!(copies.into_iter().any(|bytes| bytes == "别的\n".as_bytes()), "“new” does not have what they are told");
        assert_eq!(contents(&f.user), was);
        assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN));
        f.keep().await.unwrap();
        f.new_plan("plan_c").await.unwrap();
        f.finished().await;
    }
}

// The journal of a write-back is gone from its folder: that is not what expired means.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_without_its_journal_has_not_expired() {
    let f = Fixture::new("lm3r-expired").await;
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let id = f.write_back().await["id"].as_str().unwrap().to_string();
    let pre = f.journal_dir(&id).join("pre");
    f.harm(&id, Harm::NoJournal);
    assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"]["undoAvailable"], true);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("读不出来") && !said.contains("过期") && said.contains(&pre.display().to_string()), "{said}");
    std::fs::remove_dir_all(pre.parent().unwrap()).unwrap();
    assert!(f.undo().await.unwrap_err().contains("已经过期"));
    f.finished().await;
}

// The undo after the lost one stops as well: whole, it is carried on; damaged, both are as unknown as one.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_in_place_of_a_lost_one_can_stop_too() {
    for harm in [None, Some(Harm::Half), Some(Harm::NoFolder)] {
        for point in [CrashPoint::AfterJournal, CrashPoint::AfterStaged(0), CrashPoint::AfterOp(0)] {
            for start in [false, true] {
                let label = format!("{harm:?} {point:?} {start}");
                let (f, before, after) = lost("lm3r-twice", both, CrashPoint::AfterMovedAside(1)).await;
                let first = f.undo_id().await;
                let second = f.undo_stops(point).await;
                assert_ne!(first, second, "{label}");
                assert_eq!(f.write_back().await["undo"]["insteadOf"], json!([first]), "{label}");
                if let Some(harm) = harm {
                    f.harm(&second, harm);
                    assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN), "{label}");
                }
                if start {
                    f.restart().await;
                }
                if f.write_back().await["undo"]["state"] != "undone" {
                    f.undo().await.unwrap();
                }
                let said = f.undo_message().await;
                assert_eq!(folder(&f).0, before, "{label}: {said}");
                assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new(), "{label}");
                f.new_plan("plan_c").await.unwrap();
                f.finished().await;
            }
        }
    }
}

// The new one gave way to the user and came to nothing: what it was to take the place of is as unknown as before.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_came_to_nothing_leaves_the_lost_one_open() {
    for start in [false, true] {
        let (f, before, after) = lost("lm3r-gave-way", both, CrashPoint::AfterMovedAside(1)).await;
        let first = f.undo_id().await;
        f.undo_stops(CrashPoint::AfterStaged(0)).await;
        std::fs::write(f.user.join("说明.txt"), THEIRS).unwrap();
        if start {
            f.restart().await;
        }
        assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN), "{start}");
        let undo = f.write_back().await["undo"].clone();
        assert_eq!((&undo["id"], &undo["state"]), (&json!(first), &json!("writing")), "{start}: {undo}");
        f.undo().await.unwrap();
        let said = f.undo_message().await;
        assert_eq!(folder(&f).0, with(&before, "说明.txt", THEIRS), "{start}: {said}");
        assert_eq!(untrue(&f, &before, &after, &said, &["说明.txt"]), Vec::<String>::new(), "{start}");
        f.new_plan("plan_c").await.unwrap();
        f.finished().await;
    }
}

// ---- nothing starts from such a folder ----

fn as_mention(f: &Fixture) -> (intent::Directive, Assessment) {
    let agents = f.state.cli_store.read().unwrap().clone();
    let request = intent::Request {
        content: GOAL,
        skill_name: None,
        target_agent_id: Some("codex"),
        thinking_mode: None,
        disable_prerequisites: true,
        attachment_count: 0,
    };
    (intent::parse(&request, &agents), Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] })
}

async fn session(f: &Fixture) -> Value {
    let sid = f.session.clone();
    f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()
}

// A card, the next stage of a plan, a plan of a scheduled task, a plan without a card, a member named directly or over
// the API, a sync, and the deletion of the project; and after an undo that is done, all of that goes again.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_starts_while_an_undo_is_unknown() {
    let (f, before, _) = lost("lm3r-gate", both, CrashPoint::AfterMovedAside(0)).await;
    let (was, head) = (contents(&f.user), f.head().await);
    let is_refused = |what: &str, why: String| assert!(why.contains(UNKNOWN) && why.contains(GOAL), "{what}: {why}");
    is_refused("a card", f.new_plan("plan_card").await.unwrap_err());
    f.card("plan_next", json!({"previousStageSha": head})).await;
    is_refused("the next stage", f.approve("plan_next").await.unwrap_err());

    // Asks the user whatever the session says, and their click is the one of a card.
    let mark = r#"{"kind":"schedule","scheduleId":"sch_gone","name":"早会"}"#;
    let (sid, sql) = (f.session.clone(), "UPDATE messages SET source_json = ?1 WHERE id = 'm_user'");
    let no_card = "UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1";
    f.state.db.call(move |conn| Ok(conn.execute(sql, [mark])? + conn.execute(no_card, [sid])?)).await.unwrap();
    is_refused("a scheduled task", f.new_plan("plan_schedule").await.unwrap_err());
    f.state.db.call(|conn| Ok(conn.execute("UPDATE messages SET source_json = NULL WHERE id = 'm_user'", [])?)).await.unwrap();

    propose(&f.state, proposal(&f)).await.unwrap();
    assert!(f.state.orchestrator.registry().all().is_empty(), "a plan without a card started");

    let options = DispatchOptions { run_id: "run_api".into(), ..Default::default() };
    is_refused("the API", dispatch(&f.state, &f.session, &[task()], GOAL, options).await.unwrap_err());
    let (directive, assessment) = as_mention(&f);
    is_refused("a mention", mention::dispatch(&f.state, &session(&f).await, &directive, &assessment, vec![], "m_user").await.unwrap_err());
    is_refused("a sync", work::approve_now(&f.state, &f.user.to_string_lossy()).await.map(drop).unwrap_err());
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    assert!(routes::tests::delete_project(&f.state, &project.id, false).await.unwrap_err().contains("LOCAL_PROJECT_UNMERGED"));
    assert_eq!((contents(&f.user), f.head().await), (was, head), "something was changed");
    assert!(f.state.orchestrator.registry().all().is_empty());

    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before);
    f.approve("plan_card").await.unwrap();
    f.finished().await;
}

// One that waits goes on from the copy, without a sync: the same gate.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_does_not_go_on_while_an_undo_is_unknown() {
    let (f, _, _) = lost("lm3r-resume", both, CrashPoint::AfterMovedAside(0)).await;
    let record = f.write_back().await;
    let lost = record["undo"].clone();
    // The other run was there before the undo was found to be unknown.
    f.store(|run| run["writeBack"]["undo"] = Value::Null).await;
    f.new_plan("plan_b").await.unwrap();
    f.leave("plan_b", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING"})).await;
    f.store(|run| run["writeBack"]["undo"] = lost.clone()).await;
    let why = f.click_on("run_plan_b", "resume").await.unwrap_err().message;
    assert!(why.contains(UNKNOWN) && why.contains("请先结束这一轮"), "{why}");
    assert_eq!(f.run("run_plan_b").await.unwrap()["phase"], "INTERRUPTED");
    // What they were told to do works.
    assert!(f.undo().await.is_err(), "undone under a run that waits");
    f.click_on("run_plan_b", "end").await.unwrap();
    f.undo().await.unwrap();
    f.finished().await;
}

// The user has kept the folder, and the project can be deleted without the undo, but not without a word.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_undo_out_of_the_way_is_still_asked_about_before_a_deletion() {
    let (f, _, _) = lost("lm3r-delete", both, CrashPoint::AfterMovedAside(0)).await;
    no_copy(&f).await;
    f.undo().await.unwrap_err();
    assert_eq!(f.open_journals(), 0, "the journal is still in the way");
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let why = routes::tests::delete_project(&f.state, &project.id, false).await.unwrap_err();
    assert!(why.contains("LOCAL_PROJECT_UNMERGED") && why.contains(&f.base().join("history").display().to_string()), "{why}");
    f.end().await;
}

// ---- what may pass ----

// The journal cannot be read now, and may be later: nothing is done over it, and then it is carried on.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_cannot_be_read_for_now_is_waited_for() {
    for point in [CrashPoint::AfterMovedAside(0), CrashPoint::BeforeFinish] {
        let f = Fixture::new("lm3r-passes").await;
        let before = contents(&f.user);
        f.delivered(both).await;
        f.click("publish").await.unwrap();
        let id = f.undo_stops(point).await;
        // A folder where the journal is: every system refuses to read that, and says nothing of damage.
        let (at, away) = (f.journal_dir(&id).join("journal.json"), f.base().join("aside.json"));
        std::fs::rename(&at, &away).unwrap();
        std::fs::create_dir(&at).unwrap();
        let was = contents(&f.user);
        for _ in 0..2 {
            let said = f.undo().await.unwrap_err();
            assert!(said.contains(UNKNOWN) && said.contains("请过一会儿再撤销一次"), "{point:?}: {said}");
            let undo = f.write_back().await["undo"].clone();
            assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{point:?}: {undo}");
            assert!(f.new_plan(&format!("plan_{}", crate::util::now_ms())).await.unwrap_err().contains(UNKNOWN));
        }
        assert_eq!(contents(&f.user), was, "{point:?}");
        std::fs::remove_dir(&at).unwrap();
        std::fs::rename(&away, &at).unwrap();
        assert!(f.keep().await.unwrap_err().contains("又读得出来了"), "{point:?}");
        if f.write_back().await["undo"]["state"] != "undone" {
            f.undo().await.unwrap();
        }
        assert_eq!(contents(&f.user), before, "{point:?}: {}", f.undo_message().await);
        f.finished().await;
    }
}

const FILED: &str = "file the journal";
const SYNCED: &str = "open the folder to sync it";

fn refuse(f: &Fixture, steps: &[&'static str]) {
    let steps: Vec<Refusal> = steps.iter().map(|&step| Refusal { step, times: usize::MAX }).collect();
    refuse_everywhere(&f.base().file_name().unwrap().to_string_lossy(), &steps);
}

// It was told as done and could not be filed, and then its journal is damaged: the only copy of the old files is
// still there, and is what the user is told about.
#[tokio::test(flavor = "multi_thread")]
async fn a_told_record_that_is_damaged_keeps_its_backups() {
    for harm in [Harm::Half, Harm::NoJournal] {
        let f = Fixture::new("lm3r-told").await;
        f.delivered(both).await;
        refuse(&f, &[FILED]);
        f.click("publish").await.unwrap();
        refuse(&f, &[]);
        assert_eq!(f.open_journals(), 1);
        let backup = f.backup("说明.txt").await;
        f.harm(f.write_back().await["id"].as_str().unwrap(), harm);
        f.restart().await;
        assert_eq!(std::fs::read(&backup).unwrap(), "第一版\r\n".as_bytes(), "{harm:?}");
        let said = f.undo().await.unwrap_err();
        assert!(said.contains("读不出来") && said.contains(&backup.parent().unwrap().display().to_string()), "{harm:?}: {said}");
        f.finished().await;
    }
}

// The end of a journal that was told as done is lost, and cannot be written again: nothing goes on before it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_that_cannot_be_written_again_stops_the_next_sync() {
    let f = Fixture::new("lm3r-end").await;
    f.delivered(both).await;
    f.faults(cut(CrashPoint::BeforeFinish));
    f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let id = f.write_back().await["id"].as_str().unwrap().to_string();
    let open = std::fs::read(f.journal_dir(&id).join("journal.json")).unwrap();
    f.click("publish").await.unwrap();
    let dir = f.base().join("journal").join(&id);
    std::fs::rename(f.journal_dir(&id), &dir).unwrap();
    std::fs::write(dir.join("journal.json"), open).unwrap();
    refuse(&f, &[SYNCED]);
    let said = f.new_plan("plan_b").await.unwrap_err();
    assert!(said.contains("没能存稳"), "{said}");
    refuse(&f, &[]);
    f.new_plan("plan_c").await.unwrap();
    f.finished().await;
}

// The place for filed journals is a file: nothing can be filed, and nothing is lost or said that is not so.
#[tokio::test(flavor = "multi_thread")]
async fn with_a_file_for_the_history_everything_still_goes() {
    for stop in [None, Some(CrashPoint::AfterMovedAside(0)), Some(CrashPoint::BeforeFinish)] {
        for harmed in [false, true] {
            let label = format!("{stop:?} {harmed}");
            let f = Fixture::new("lm3r-file").await;
            let before = contents(&f.user);
            f.delivered(both).await;
            let history = f.base().join("history");
            assert!(!history.exists());
            std::fs::write(&history, b"x").unwrap();
            f.click("publish").await.unwrap();
            let after = contents(&f.user);
            assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"]["undoAvailable"], true, "{label}");
            if let Some(point) = stop {
                let id = f.undo_stops(point).await;
                if harmed {
                    f.harm(&id, Harm::Half);
                }
                f.restart().await;
            }
            if f.write_back().await["undo"]["state"] != "undone" {
                f.undo().await.unwrap();
            }
            let said = f.undo_message().await;
            assert_eq!(folder(&f).0, before, "{label}: {said}");
            assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new(), "{label}");
            // Well again, all of it is filed, and nothing is done once more.
            std::fs::remove_file(&history).unwrap();
            f.restart().await;
            assert_eq!(folder(&f).0, before, "{label}");
            assert_eq!(f.write_back().await["undo"]["state"], "undone", "{label}");
            f.new_plan("plan_b").await.unwrap();
            f.finished().await;
        }
    }
}
