//! An undo that stopped in the middle and whose journal nobody can read (`local/lost.rs`), in whole runs: every
//! file is the old one, the member's, or named with the place of what it was; nothing is said to be the user's
//! doing that the program did; and nothing starts from the folder until that is settled.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::complexity::{Assessment, Level};
use super::dispatch::{DispatchOptions, dispatch};
use super::local_publish_tests::{RUN, contents, three};
use super::local_reasons_tests::ReadOnly;
use super::local_run_tests::{Fixture, proposal, task};
use super::local_settle_tests::cut;
use super::plans::propose;
use super::{delivery, intent, mention, recovery_ops};
use crate::local::evidence_tests::{Refusal, refuse_everywhere};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{routes, work};
use crate::repo;

#[path = "local_unseen_tests.rs"]
mod unseen;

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
    /// A file where the folder was.
    File,
    /// It cannot be read now, and may be later (`heal`).
    Held,
}

const HARMS: [Harm; 7] = [Harm::Half, Harm::Empty, Harm::Newer, Harm::Zeros, Harm::NoJournal, Harm::NoFolder, Harm::File];

/// Nothing is left of the journal.
fn is_gone(harm: Harm) -> bool {
    matches!(harm, Harm::NoFolder | Harm::File)
}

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
            Harm::File => {
                std::fs::remove_dir_all(&dir).unwrap();
                std::fs::write(&dir, b"x").unwrap();
            }
            Harm::Held => {
                std::fs::rename(&at, dir.join("aside.json")).unwrap();
                std::fs::create_dir(&at).unwrap();
            }
        }
    }

    fn heal(&self, id: &str) {
        let dir = self.journal_dir(id);
        std::fs::remove_dir(dir.join("journal.json")).unwrap();
        std::fs::rename(dir.join("aside.json"), dir.join("journal.json")).unwrap();
    }

    async fn write_back_of(&self, run: &str) -> Value {
        self.run(run).await.unwrap()["writeBack"].clone()
    }

    async fn undo_of(&self, run: &str) -> Result<Value, String> {
        let now = self.run(run).await.unwrap();
        let input = json!({"revision": now["revision"], "writeBackId": now["writeBack"]["id"]});
        recovery_ops::undo_write_back(&self.state, &self.session, run, &input).await
    }

    async fn keep_of(&self, run: &str) -> Result<Value, String> {
        let now = self.run(run).await.unwrap();
        let input =
            json!({"revision": now["revision"], "writeBackId": now["writeBack"]["id"], "leaveUndo": now["writeBack"]["undo"]["id"]});
        recovery_ops::undo_write_back(&self.state, &self.session, run, &input).await
    }

    async fn store_of(&self, run: &'static str, write_back: Value) {
        let mut now = self.run(run).await.unwrap();
        now["writeBack"] = write_back;
        self.state.db.call(move |conn| super::runs::save_run(conn, run, &now)).await.unwrap();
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

/// Two files written back. `again` puts the folder, the journals and the run back as that left them.
struct Bench {
    f: Fixture,
    before: Files,
    after: Files,
    run: Value,
    saved: crate::util::TestDir,
}

impl Bench {
    async fn new(label: &str) -> Bench {
        let f = Fixture::new(label).await;
        let before = contents(&f.user);
        f.delivered(both).await;
        f.click("publish").await.unwrap();
        let (after, run) = (contents(&f.user), f.run(RUN).await.unwrap());
        let saved = crate::util::test_dir("lm3r-saved");
        copy(&f.base().join("history"), &saved.join("history"));
        Bench { f, before, after, run, saved }
    }

    async fn again(&self) {
        let (f, base) = (&self.f, self.f.base());
        for (rel, _) in contents(&f.user) {
            std::fs::remove_file(f.user.join(rel)).unwrap();
        }
        for (rel, bytes) in &self.after {
            std::fs::write(f.user.join(rel), bytes).unwrap();
        }
        for dir in ["journal", "history"] {
            let _ = std::fs::remove_dir_all(base.join(dir));
        }
        copy(&self.saved.join("history"), &base.join("history"));
        f.store(|now| now["writeBack"] = self.run["writeBack"].clone()).await;
    }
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
    let bench = Bench::new(&format!("lm3r-{harm:?}")).await;
    let Bench { f, before, after, .. } = &bench;
    let (mut wrong, mut cells, mut aside) = (Vec::new(), 0, 0);
    for point in points {
        for then in [Then::Click, Then::Start, Then::Plan] {
            let label = format!("{harm:?} {point:?} {then:?}");
            bench.again().await;
            let id = f.undo_stops(point).await;
            f.harm(&id, harm);
            let (files, beside) = folder(f);
            // Without its journal the undo is only known by what it did to the files.
            let unknown = !is_gone(harm) || files != *after;
            aside += usize::from(files.len() < before.len());
            let mut bad = Vec::new();
            match then {
                Then::Click => {}
                Then::Start => f.restart().await,
                Then::Plan => {
                    let answer = f.new_plan(&format!("plan_{point:?}")).await;
                    match &answer {
                        Err(why) if unknown && why.contains(UNKNOWN) && why.contains(GOAL) => {}
                        Ok(()) if !unknown => {}
                        _ => bad.push(format!("a plan came to {answer:?}")),
                    }
                    if answer.is_ok() {
                        // Its run would keep the next cells from an undo.
                        f.leave(&format!("plan_{point:?}"), json!({"phase": "ENDED", "settled": true})).await;
                    }
                }
            }
            if folder(f).0 != files {
                bad.push("the folder was changed by a look at it".into());
            }
            let undo = f.write_back().await["undo"].clone();
            if unknown && (undo["state"] != "writing" || undo["id"] != json!(id)) {
                bad.push(format!("the undo is not open any more: {undo}"));
            }
            if unknown && is_gone(harm) && then != Then::Click {
                let said = undo["message"].as_str().unwrap_or_default();
                // Away by the doing of the undo, and named with what is next to it.
                let away = before.iter().map(|(rel, _)| rel.as_str()).filter(|rel| !files.iter().any(|(there, _)| there == rel));
                bad.extend(untrue(f, before, after, said, &away.collect::<Vec<_>>()));
                let unnamed = beside.iter().filter(|(rel, _)| !said.contains(rel));
                bad.extend(unnamed.map(|(rel, _)| format!("{rel} is there, and is not named: {said}")));
                if !f.said(said).await {
                    bad.push("the session has no word of it".into());
                }
            }
            let answer = f.undo().await;
            let undo = f.write_back().await["undo"].clone();
            let said = format!("{} {}", undo["message"].as_str().unwrap_or_default(), answer.as_ref().err().map_or("", |e| e));
            bad.extend(untrue(f, before, after, &said, &[]));
            let (now, ours) = folder(f);
            if now != *before || undo["state"] != "undone" || answer.is_err() {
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
    bench.f.finished().await;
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

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_with_a_file_for_its_record_loses_no_file() {
    every_stop_with(HARMS[6]).await;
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
    let said = recovery_ops::undo_write_back(&f.state, &f.session, RUN, &input).await.unwrap_err();
    assert!(said.contains("状态已变化"), "{said}");
    // And on something older than what is shown now.
    let input = json!({"revision": 0, "writeBackId": run["writeBack"]["id"], "leaveUndo": run["writeBack"]["undo"]["id"]});
    let said = recovery_ops::undo_write_back(&f.state, &f.session, RUN, &input).await.unwrap_err();
    assert!(said.contains("请刷新后再看一遍"), "{said}");
    assert_eq!(f.write_back().await["undo"], run["writeBack"]["undo"]);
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
    let before = contents(&f.user);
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
    std::fs::write(f.journal_dir(&id).join("journal.json"), &whole).unwrap();
    let was = contents(&f.user);
    f.restart().await;
    f.new_plan("plan_b").await.unwrap();
    assert_eq!(contents(&f.user), was);
    assert_eq!(f.write_back().await["undo"]["left"], true);
    f.leave("plan_b", json!({"phase": "ENDED", "settled": true})).await;
    // Nor does it count as done, should its journal say so one day.
    let at = f.journal_dir(&id).join("journal.json");
    let mut journal: Value = serde_json::from_slice(&whole).unwrap();
    journal["state"] = json!("applied");
    std::fs::write(at, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
    f.restart().await;
    assert_eq!(f.write_back().await["undo"]["left"], true);
    for (name, bytes) in &before {
        std::fs::write(f.backup(name).await, bytes).unwrap();
    }
    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before, "{}", f.undo_message().await);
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
    let told = routes::tests::told_first(&f.state, &project.id).await;
    assert!(told["found"].to_string().contains("停在了半路"), "{told}");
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
    // Nor is the folder kept as it is while a run waits that was planned on what it had been.
    f.store(|run| run["writeBack"]["undo"]["mayLeave"] = json!(true)).await;
    let said = f.keep().await.unwrap_err();
    assert!(said.contains("还有一轮任务在等你决定"), "{said}");
    assert_eq!(f.write_back().await["undo"].get("left"), None);
    f.store(|run| run["writeBack"]["undo"] = lost.clone()).await;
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
    let told = routes::tests::told_first(&f.state, &project.id).await;
    let history = f.base().join("history").display().to_string();
    let has_history = told["found"].as_array().unwrap().iter().any(|one| {
        one["kind"] == "halfway"
            && one["text"].as_str().is_some_and(|t| t.contains("停在了半路"))
            && one["detail"].as_str().is_some_and(|d| d.contains(&history))
    });
    assert!(has_history, "history={history} told={told}");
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

// ---- LM3-R2: what else the undo that nobody can read comes in the way of ----

const LATER: &str = "run_plan_b";
const OTHERS: &str = "先不撤销别的写回，这次点击没有动你的文件夹";

/// Two write-backs, both into the same file, and an undo of the later one that stops with that file moved away. With
/// the files before the first one, after it, and the id of the undo.
async fn two(label: &str, harm: Harm) -> (Fixture, Files, Files, String) {
    let f = Fixture::new(label).await;
    let before = contents(&f.user);
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let after = contents(&f.user);
    f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("别的.txt"), "第二轮\n").unwrap()).await;
    f.click_on(LATER, "publish").await.unwrap();
    f.faults(cut(CrashPoint::AfterMovedAside(0)));
    f.undo_of(LATER).await.unwrap_err();
    f.faults(TestHooks::default());
    let id = f.write_back_of(LATER).await["undo"]["id"].as_str().unwrap().to_string();
    f.harm(&id, harm);
    assert_eq!(folder(&f).0, after[1..], "the file was not moved away");
    (f, before, after, id)
}

// The file is away by the doing of the program: the other one, which wrote it too, may not take that for the user's.
#[tokio::test(flavor = "multi_thread")]
async fn an_earlier_write_back_waits_for_the_undo_that_nobody_can_read() {
    for harm in [Harm::Half, Harm::Held, Harm::NoFolder, Harm::File] {
        for start in [false, true] {
            let label = format!("{harm:?} {start}");
            let (f, before, after, id) = two("lm3r2-two", harm).await;
            if start {
                f.restart().await;
            }
            let was = contents(&f.user);
            for _ in 0..2 {
                let said = f.undo().await.expect_err(&label);
                assert!(said.contains(UNKNOWN) && said.contains(OTHERS), "{label}: {said}");
                assert!(said.contains("“改说明”（写了 别的.txt）那次写回") && !said.contains("你后来"), "{label}: {said}");
            }
            assert_eq!((contents(&f.user), &f.write_back().await["undo"]), (was, &Value::Null), "{label}");
            if harm == Harm::Held {
                f.heal(&id);
            }
            f.undo_of(LATER).await.unwrap();
            let said = f.write_back_of(LATER).await["undo"]["message"].as_str().unwrap().to_string();
            assert_eq!(folder(&f).0, after, "{label}: {said}");
            f.undo().await.unwrap();
            let said = f.undo_message().await;
            assert_eq!(folder(&f).0, before, "{label}: {said}");
            assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new(), "{label}");
            f.finished().await;
        }
    }
}

// The user has the folder stay without the file. It is still the program that had moved it away.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_a_later_undo_had_moved_away_is_not_said_to_be_changed() {
    let (f, before, after, _) = two("lm3r2-left", Harm::Held).await;
    f.undo_of(LATER).await.unwrap_err();
    f.keep_of(LATER).await.unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f).0, before, "{said}");
    assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new());
    assert!(said.contains("已经用备份放回来了：别的.txt。"), "{said}");
    f.finished().await;
}

// Nobody can read either of them: neither waits for the other for ever, and the later one goes first.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_undos_that_nobody_can_read_the_later_goes_first() {
    let (f, before, after, id) = two("lm3r2-both", Harm::Half).await;
    // As if the later one were not there, for as long as the earlier one takes to stop.
    let (journal, aside) = (f.journal_dir(&id), f.base().join("aside"));
    std::fs::rename(&journal, &aside).unwrap();
    let open = f.write_back_of(LATER).await;
    let mut not_open = open.clone();
    not_open["undo"] = Value::Null;
    f.store_of(LATER, not_open).await;
    let first = f.undo_stops(CrashPoint::AfterJournal).await;
    f.harm(&first, Harm::Half);
    std::fs::rename(&aside, &journal).unwrap();
    f.store_of(LATER, open).await;

    let said = f.undo().await.unwrap_err();
    assert!(said.contains(OTHERS) && said.contains("（写了 别的.txt）"), "{said}");
    f.undo_of(LATER).await.unwrap();
    assert_eq!(folder(&f).0, after);
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f).0, before, "{said}");
    assert_eq!(untrue(&f, &before, &after, &said, &[]), Vec::<String>::new());
    f.finished().await;
}

// Nothing is left of the journal, and the user has changed what the undo had not come to: what it did is told all the
// same, and what it left next to the files.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_undo_without_any_record_did_is_told() {
    let points = [
        CrashPoint::AfterStaged(0),
        CrashPoint::AfterMovedAside(0),
        CrashPoint::AfterPlaced(0),
        CrashPoint::AfterOp(0),
        CrashPoint::AfterStaged(1),
        CrashPoint::AfterMovedAside(1),
        CrashPoint::AfterPlaced(1),
    ];
    let bench = Bench::new("lm3r2-did").await;
    let Bench { f, before, after, .. } = &bench;
    let (mut wrong, mut cells) = (Vec::new(), 0);
    for harm in [Harm::NoFolder, Harm::File] {
        for point in points {
            for (theirs, start) in [(&["说明.txt"][..], false), (&["说明.txt"][..], true), (&["别的.txt", "说明.txt"][..], true)] {
                bench.again().await;
                let id = f.undo_stops(point).await;
                f.harm(&id, harm);
                let done = theirs.len() == 1 && folder(f).0[0] == before[0];
                for name in theirs {
                    std::fs::write(f.user.join(name), THEIRS).unwrap();
                }
                if start {
                    f.restart().await;
                }
                let answer = f.undo().await;
                let undo = f.write_back().await["undo"].clone();
                let said = format!("{} {}", undo["message"].as_str().unwrap_or_default(), answer.as_ref().err().map_or("", |e| e));
                let mut bad = untrue(f, before, after, &said, theirs);
                let (now, beside) = folder(f);
                bad.extend(
                    theirs.iter().filter(|name| !now.contains(&(name.to_string(), THEIRS.into()))).map(|name| format!("{name} is gone")),
                );
                bad.extend(beside.iter().filter(|(rel, _)| !said.contains(rel)).map(|(rel, _)| format!("{rel} is not named: {said}")));
                if theirs.len() == 1 && now[0] != before[0] {
                    bad.push(format!("the other one was not put back: {said}"));
                }
                if done && (said.contains("保持原样") || undo["state"] != "undone" || !said.contains("其余的文件已经是写回之前的内容。"))
                {
                    bad.push(format!("it had done one: {undo} {said}"));
                }
                cells += 1;
                wrong.extend(bad.into_iter().map(|one| format!("{harm:?} {point:?} {theirs:?} {start}: {one}")));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong in {cells} cells:\n{}", wrong.len(), wrong.join("\n"));
    bench.f.finished().await;
}

// The record of the write-back is gone as well, as after thirty days: what is next to the files is all there is.
#[tokio::test(flavor = "multi_thread")]
async fn without_any_record_what_lies_beside_the_files_is_named() {
    for known in [false, true] {
        let bench = Bench::new("lm3r2-expired").await;
        let f = &bench.f;
        let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
        f.harm(&id, Harm::NoFolder);
        std::fs::remove_dir_all(f.base().join("history")).unwrap();
        if !known {
            // As a kernel before this one left it.
            f.store(|now| now["writeBack"]["undo"] = Value::Null).await;
        }
        f.restart().await;
        let answer = f.undo().await.unwrap_err();
        let said = format!("{answer} {}", f.undo_message().await);
        assert!(said.contains("已经过期") && said.contains("这些文件现在不在原处：别的.txt。"), "{known}: {said}");
        let beside = folder(f).1;
        assert_eq!(beside.len(), 2);
        for (rel, _) in beside {
            assert!(said.contains(&rel), "{known}: {rel} is not named: {said}");
        }
        if known {
            // That is the way out of it: it can be asked for again.
            assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"]["undoAvailable"], true);
            assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN));
            f.keep().await.unwrap();
        }
        f.new_plan("plan_c").await.unwrap();
        bench.f.finished().await;
    }
}

// A journal that is whole JSON and lacks what a step needs can neither be carried on nor taken back.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_without_one_of_its_parts_makes_the_record_a_damaged_one() {
    let bench = Bench::new("lm3r2-part").await;
    let Bench { f, before, after, .. } = &bench;
    let (mut wrong, mut cells) = (Vec::new(), 0);
    for point in [CrashPoint::AfterMovedAside(0), CrashPoint::AfterMovedAside(1), CrashPoint::BeforeFinish] {
        // The last one is there, and leads out of the record.
        for part in ["oldHash", "newHash", "oldMode", "newMode", "pre", "post", "../pre"] {
            for k in 0..2 {
                bench.again().await;
                let id = f.undo_stops(point).await;
                let at = f.journal_dir(&id).join("journal.json");
                let mut journal: Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
                if part == "../pre" {
                    journal["ops"][k]["pre"] = json!("../../pre/0");
                } else {
                    assert!(!journal["ops"][k][part].is_null(), "{part} is not there");
                    journal["ops"][k].as_object_mut().unwrap().remove(part);
                }
                std::fs::write(&at, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
                let was = contents(&f.user);
                f.restart().await;
                let mut bad = Vec::new();
                if contents(&f.user) != was || f.write_back().await["undo"]["state"] != "writing" {
                    bad.push(format!("it was carried on: {}", f.write_back().await["undo"]));
                }
                let answer = f.undo().await;
                let undo = f.write_back().await["undo"].clone();
                if folder(f).0 != *before || undo["state"] != "undone" {
                    bad.push(format!("it was not undone: {answer:?} {undo}"));
                }
                bad.extend(untrue(f, before, after, undo["message"].as_str().unwrap_or_default(), &[]));
                cells += 1;
                wrong.extend(bad.into_iter().map(|one| format!("{point:?} {part} {k}: {one}")));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong in {cells} cells:\n{}", wrong.len(), wrong.join("\n"));
    bench.f.finished().await;
}

// The same of a write-back that a restart carried through: without its outcome nobody knows that it was, and that is
// no reason to say that it has expired.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_without_its_outcome_has_not_expired() {
    let f = Fixture::new("lm3r2-outcome").await;
    f.delivered(both).await;
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await;
    f.restart().await;
    let at = f.journal_dir(f.write_back().await["id"].as_str().unwrap()).join("journal.json");
    let mut journal: Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    assert_eq!((&journal["state"], &journal["outcome"]), (&json!("recovered"), &json!("forward")));
    journal["outcome"] = Value::Null;
    std::fs::write(&at, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
    let was = contents(&f.user);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("撤销要用的记录现在读不出来") && !said.contains("已经过期"), "{said}");
    assert_eq!(contents(&f.user), was);
    f.finished().await;
}

// ---- the checks that the acceptance of LM3-R could take out without a test going red ----

// The other action that goes on with a run from the copy as it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_not_made_ready_while_an_undo_is_unknown() {
    let (f, _, _) = lost("lm3r2-prepare", both, CrashPoint::AfterMovedAside(0)).await;
    let undo = f.write_back().await["undo"].clone();
    f.store(|run| run["writeBack"]["undo"] = Value::Null).await;
    f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("新.txt"), "x").unwrap()).await;
    let sha = f.run(LATER).await.unwrap()["candidateSha"].clone();
    let ready = json!({"phase": "BLOCKED", "settled": true, "blockReason": "MISSING_DEPENDENCY",
        "preflight": {"eligible": true, "sha": sha, "lockHash": "h"}});
    let mut run = f.run(LATER).await.unwrap();
    for (key, value) in ready.as_object().unwrap() {
        run[key] = value.clone();
    }
    run["review"]["passed"] = json!(false);
    f.state.db.call(move |conn| super::runs::save_run(conn, LATER, &run)).await.unwrap();
    f.store(|run| run["writeBack"]["undo"] = undo.clone()).await;
    let why = f.click_on(LATER, "prepare").await.unwrap_err().message;
    assert!(why.contains(UNKNOWN) && why.contains("请先结束这一轮"), "{why}");
    assert_eq!(f.run(LATER).await.unwrap()["phase"], "BLOCKED");
    f.finished().await;
}

// A name of the program is no proof: only the member's version next to a file says that an undo moved it away. And
// what nobody has another copy of is not called spare.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_of_unknown_content_next_to_the_users_proves_nothing_and_is_not_spare() {
    let f = Fixture::new("lm3r2-foreign").await;
    let before = contents(&f.user);
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let foreign = format!(".agentoffice-{}.old", "0a".repeat(16));
    std::fs::write(f.user.join(&foreign), "only here").unwrap();
    std::fs::remove_file(f.user.join("说明.txt")).unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert_eq!(folder(&f), (before[..1].to_vec(), vec![(foreign.clone(), b"only here".to_vec())]), "{said}");
    assert!(said.contains("这些文件你后来又改过，没有动：说明.txt。") && !said.contains("放回来了"), "{said}");
    assert!(said.contains(&format!("请先看一眼再决定删不删：“{foreign}”。")) && !said.contains("可以自己删掉"), "{said}");
    f.finished().await;
}

// The folder of a file is gone, and what the undo had put next to it with it: it is not made anew behind the back of
// the user, and nothing says that the file is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_is_not_put_back_into_a_folder_that_is_gone() {
    let user = crate::util::test_dir("lm3r2-sub-user");
    std::fs::create_dir(user.join("sub")).unwrap();
    std::fs::write(user.join("sub/a.txt"), "old a").unwrap();
    let f = Fixture::of("lm3r2-sub", user).await;
    let before = contents(&f.user);
    f.delivered(|candidate| std::fs::write(candidate.join("sub/a.txt"), "new a").unwrap()).await;
    f.click("publish").await.unwrap();
    let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
    f.harm(&id, Harm::Half);
    std::fs::remove_dir_all(f.user.join("sub")).unwrap();
    let was = contents(&f.user);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("这些文件现在没法恢复，所以这次没有动你的文件夹：sub/a.txt。"), "{said}");
    assert!(contents(&f.user) == was && !f.user.join("sub").exists());
    // With the folder there again it works.
    std::fs::create_dir(f.user.join("sub")).unwrap();
    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before);
    f.finished().await;
}

// The copy that a backup is made from can change between the look at it and the copying.
#[test]
fn a_backup_is_only_made_anew_from_the_very_same_content() {
    use crate::local::{journal::blob_id_file, lost::make_again};
    let dir = crate::util::test_dir("lm3r2-again");
    let (from, pre) = (dir.join("from"), dir.join("pre").join("0"));
    std::fs::write(&from, "whole").unwrap();
    let hash = blob_id_file(&from).unwrap().unwrap();
    std::fs::write(&from, "changed").unwrap();
    std::fs::create_dir(dir.join("pre")).unwrap();
    std::fs::write(&pre, "broken").unwrap();
    make_again(&from, &pre, &hash).unwrap_err();
    assert_eq!(std::fs::read(&pre).unwrap(), b"broken");
    std::fs::write(&from, "whole").unwrap();
    make_again(&from, &pre, &hash).unwrap();
    assert_eq!(std::fs::read(&pre).unwrap(), b"whole");
}

// An undo that put a file back as a new one, and that no run knows of: it was undone all the same, and the member's
// version that is there now came by another hand.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_put_a_file_back_counts_as_one_when_nobody_was_told() {
    let edit = |candidate: &Path| std::fs::write(candidate.join("别的.txt"), MEMBER).unwrap();
    let (f, before, _) = lost("lm3r2-untold", edit, CrashPoint::AfterMovedAside(0)).await;
    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before);
    f.store(|run| run["writeBack"]["undo"] = Value::Null).await;
    std::fs::write(f.user.join("别的.txt"), MEMBER).unwrap();
    let was = contents(&f.user);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("分不清这些文件现在的内容是不是这一次写回的：别的.txt。"), "{said}");
    assert_eq!(contents(&f.user), was);
    f.finished().await;
}

// Where `NOTES.TXT` is `notes.txt`, a file that is put back has the name the user gave it.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_put_back_has_the_name_the_user_gave_it() {
    let user = crate::util::test_dir("lm3r2-name-user");
    if !crate::local::writeback::volume_ignores_case(&user) {
        return;
    }
    std::fs::write(user.join("notes.txt"), "old").unwrap();
    let f = Fixture::of("lm3r2-name", user).await;
    f.delivered(|candidate| std::fs::write(candidate.join("notes.txt"), "new").unwrap()).await;
    // After the copy was made: it has the other name.
    std::fs::rename(f.user.join("notes.txt"), f.user.join("NOTES.TXT")).unwrap();
    f.click("publish").await.unwrap();
    let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
    f.harm(&id, Harm::Half);
    assert!(!folder(&f).0.iter().any(|(rel, _)| rel.eq_ignore_ascii_case("notes.txt")), "it was not moved away");
    f.undo().await.unwrap();
    let (now, _) = folder(&f);
    assert!(now.contains(&("NOTES.TXT".to_string(), b"old".to_vec())), "{now:?}");
    f.finished().await;
}

// ---- an undo that stops for a read-only file, and one that nobody can read ----

const READ_ONLY: &str = "“说明.txt”是只读的，请先去掉只读，然后再撤销一次。";

// First the one that nobody can read, then the file: each is told when it is what is in the way, and neither uses the
// undo up.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_file_is_told_once_nothing_else_has_to_be_undone_first() {
    let (f, before, after, _) = two("lm3r2-first", Harm::Half).await;
    let read_only = ReadOnly::new(f.user.join("说明.txt"));
    let was = contents(&f.user);
    let said = f.undo().await.unwrap_err();
    assert!(said.contains(OTHERS) && !said.contains("只读"), "{said}");
    assert_eq!((contents(&f.user), &f.write_back().await["undo"]), (was, &Value::Null));
    f.undo_of(LATER).await.unwrap();
    let said = f.undo().await.unwrap_err();
    assert!(said.contains(READ_ONLY) && said.contains("没有撤销，你的文件夹保持原样。"), "{said}");
    assert_eq!((folder(&f).0, &f.write_back().await["undo"]), (after, &Value::Null));
    drop(read_only);
    f.undo().await.unwrap();
    assert_eq!(folder(&f).0, before);
    f.finished().await;
}

// The undo that nobody can read is of the same write-back: a file that is read-only does not end it, and nothing starts
// from the folder meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_nobody_can_read_stays_open_when_a_file_is_read_only() {
    for harm in [Harm::Half, Harm::NoFolder] {
        let bench = Bench::new("lm3r2-read-only").await;
        let Bench { f, before, after, .. } = &bench;
        let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
        f.harm(&id, harm);
        let read_only = ReadOnly::new(f.user.join("说明.txt"));
        let was = folder(f).0;
        for again in 0..2 {
            let said = f.undo().await.unwrap_err();
            assert!(said.contains(READ_ONLY) && !said.contains("你后来"), "{harm:?} {again}: {said}");
            let undo = f.write_back().await["undo"].clone();
            assert_eq!((&undo["state"], &undo["mayLeave"]), (&json!("writing"), &json!(true)), "{harm:?} {again}: {undo}");
            assert_eq!(untrue(f, before, after, undo["message"].as_str().unwrap(), &["别的.txt"]), Vec::<String>::new());
            assert_eq!(folder(f).0, was, "{harm:?} {again}");
            assert!(f.new_plan(&format!("plan_{again}")).await.unwrap_err().contains(UNKNOWN));
        }
        drop(read_only);
        f.undo().await.unwrap();
        assert_eq!(folder(f).0, *before, "{harm:?}: {}", f.undo_message().await);
        bench.f.finished().await;
    }
}
