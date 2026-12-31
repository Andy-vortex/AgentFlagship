//! Once a write-back left files to the user, or set something of theirs aside, every record and every
//! word that follows still says which files and where, whatever becomes of the run.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::git_run::{Base, RunIntegration};
use super::local_publish_tests::{RUN, contents, read};
use super::local_run_tests::{Fixture, git};
use super::local_settle_tests::cut;
use crate::local::journal;
use crate::local::publish::{self, Landing};
use crate::local::settle;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::Unreadable;

/// Two files, written in this order.
const FIRST: &str = "别的.txt";
const SECOND: &str = "说明.txt";
const ASIDE: &str = "用户写进去的\r\n";

fn two(candidate: &Path) {
    std::fs::write(candidate.join(FIRST), "成员写的一\n").unwrap();
    std::fs::write(candidate.join(SECOND), "成员写的二\r\n").unwrap();
}

fn busy() -> TestHooks {
    let code = if cfg!(windows) { 32 } else { 16 };
    TestHooks { fail_attempt: Some(Arc::new(move |_, _| Some(std::io::Error::from_raw_os_error(code)))), ..Default::default() }
}

/// As the power leaves the run while its write-back is at work.
fn at_work(run: &mut Value) {
    run["phase"] = json!("PUBLISHING");
    run["settled"] = json!(false);
    run["writeBack"]["state"] = json!("writing");
    run["writeBack"]["message"] = json!("");
}

fn write(f: &Fixture, name: &str, text: &str) {
    std::fs::write(f.user.join(name), text).unwrap();
}

fn dir(f: &Fixture, place: &str) -> PathBuf {
    f.mirror.parent().unwrap().join(place)
}

/// A write-back that gave way: the first file has the user's content, and what they wrote into the second
/// while it was set aside was put away. Returns where.
async fn gave_way(label: &str, by_start: bool) -> (Fixture, PathBuf) {
    let f = Fixture::new(label).await;
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::AfterMovedAside(1))).await;
    f.faults(TestHooks::default());
    let open = std::fs::read_dir(dir(&f, "journal")).unwrap().next().unwrap().unwrap().path();
    let aside = journal::read(&open).unwrap().ops[1].old.clone();
    write(&f, &aside, ASIDE);
    write(&f, SECOND, "第一版\r\n");
    write(&f, FIRST, "用户写的一\n");
    if by_start {
        f.store(at_work).await;
        f.restart().await;
    } else {
        f.click("publish").await.unwrap_err();
    }
    let record = record(&f).await;
    let at = PathBuf::from(record["rescued"][0].as_str().unwrap_or_else(|| panic!("{record}")));
    named(&f, if by_start { "restored" } else { "conflict" }, &[FIRST], &at).await;
    (f, at)
}

async fn record(f: &Fixture) -> Value {
    f.run(RUN).await.unwrap()["writeBack"].clone()
}

fn names(record: &Value, state: &str, kept: &[&str], at: &Path) {
    let said = record["message"].as_str().unwrap();
    assert_eq!(record["state"], state, "{record}");
    assert_eq!(record["rescued"], json!([at.to_string_lossy()]), "{state}: {record}");
    assert!(said.contains(&format!("“{SECOND}”的在“{}”", at.display())), "{state}: {said}");
    assert_eq!(record.get("kept").cloned().unwrap_or(json!([])), json!(kept), "{state}: {record}");
    for name in kept {
        assert!(
            said.split("保留了你的内容：").skip(1).any(|rest| rest.split('。').next().unwrap().contains(name)),
            "{state}: {name}: {said}"
        );
    }
    assert!(!said.contains("保持原样"), "{state}: {said}");
    assert_eq!(said.matches(&*at.to_string_lossy()).count(), 1, "{state}: said twice: {said}");
    assert_eq!(read(at.to_path_buf()), ASIDE);
}

/// The record of the run is in this state and names all of it, and so does what the user is shown.
async fn named(f: &Fixture, state: &str, kept: &[&str], at: &Path) {
    names(&record(f).await, state, kept, at);
    let run = f.run(RUN).await.unwrap();
    let receipt = super::delivery::live(&run).await;
    assert_eq!((&receipt["writeBack"]["rescued"], receipt["writeBack"].get("rescuedFiles")), (&json!([at.to_string_lossy()]), None));
}

async fn forget(f: &Fixture) {
    let sid = f.session.clone();
    let sql = "DELETE FROM messages WHERE type = 'SYSTEM_EVENT' AND session_id = ?1";
    f.state.db.call(move |conn| Ok(conn.execute(sql, [sid])?)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn every_further_try_still_names_them() {
    let (f, at) = gave_way("l6-left-tries", false).await;
    // Another conflict, by either click.
    f.click("publish").await.unwrap_err();
    named(&f, "conflict", &[FIRST], &at).await;
    write(&f, FIRST, "用户又写的一\n");
    f.click("overwrite").await.unwrap_err();
    named(&f, "conflict", &[FIRST], &at).await;
    // Nothing in the way any more but other programs.
    write(&f, FIRST, "别的\n");
    f.faults(busy());
    f.click("publish").await.unwrap_err();
    named(&f, "busy", &[FIRST], &at).await;
    f.faults(TestHooks::default());
    // The folder is away.
    let away = PathBuf::from(format!("{}-away", f.user.display()));
    std::fs::rename(&*f.user, &away).unwrap();
    f.click("publish").await.unwrap_err();
    std::fs::rename(&away, &*f.user).unwrap();
    named(&f, "failed", &[FIRST], &at).await;
    // It cannot even be begun, or was cancelled while it waited.
    let run = f.run(RUN).await.unwrap();
    names(&publish::not_begun(&run, "x"), "failed", &[FIRST], &at);
    let text = |key: &str| run[key].as_str().unwrap().to_string();
    let base = Base {
        workspace: text("workspace"),
        repository: text("repository"),
        original_branch: text("originalBranch"),
        original_sha: text("originalSha"),
    };
    let (path, branch, sha) = (text("candidatePath"), text("candidateBranch"), text("candidateSha"));
    let candidate = RunIntegration::reconnect(&base, Path::new(&path), &branch, &sha).await.unwrap();
    let Landing::Waiting(stopped) = publish::land(&f.state, &candidate, &run, None, async { None }, || true).await else {
        panic!("written")
    };
    names(&stopped, "stopped", &[FIRST], &at);
    // Cut off in the middle, and not to be ended at the next click either.
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    named(&f, "unfinished", &[FIRST], &at).await;
    f.faults(TestHooks::default());
    let held = Unreadable::new(&f.user.join(SECOND));
    f.click("publish").await.unwrap_err();
    drop(held);
    named(&f, "unfinished", &[FIRST], &at).await;
    // That one gives way as well.
    write(&f, SECOND, "用户写的二\r\n");
    f.click("publish").await.unwrap_err();
    named(&f, "conflict", &[FIRST, SECOND], &at).await;
    // The run is over: the record, its summary and the session say it.
    forget(&f).await;
    f.click("end").await.unwrap();
    named(&f, "stopped", &[FIRST, SECOND], &at).await;
    let run = f.run(RUN).await.unwrap();
    assert!(run["summary"].as_str().unwrap().contains(&*at.to_string_lossy()), "{}", run["summary"]);
    assert!(f.said(&at.to_string_lossy()).await && f.said(FIRST).await, "not said in the session");
    f.finished().await;
}

// The power goes during a later try: nothing of it is known but what is on the record.
#[tokio::test(flavor = "multi_thread")]
async fn every_start_still_names_them() {
    let (f, at) = gave_way("l6-left-starts", true).await;
    write(&f, FIRST, "别的\n");
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    let id = record(&f).await["id"].as_str().unwrap().to_string();
    let start = async |id: &str| {
        let id = json!(id);
        f.store(move |run| {
            at_work(run);
            run["writeBack"]["id"] = id.clone();
        })
        .await;
        forget(&f).await;
        f.restart().await;
        assert!(f.said(&at.to_string_lossy()).await, "not said in the session");
    };
    let away = PathBuf::from(format!("{}-away", f.user.display()));
    std::fs::rename(&*f.user, &away).unwrap();
    start(&id).await;
    std::fs::rename(&away, &*f.user).unwrap();
    named(&f, "unfinished", &[FIRST], &at).await;
    let held = Unreadable::new(&f.user.join(SECOND));
    start(&id).await;
    drop(held);
    named(&f, "unfinished", &[FIRST], &at).await;
    write(&f, SECOND, "用户写的二\r\n");
    start(&id).await;
    named(&f, "restored", &[FIRST, SECOND], &at).await;
    // Before its journal was there, and one nobody can read.
    start("wb-none").await;
    named(&f, "failed", &[FIRST, SECOND], &at).await;
    std::fs::create_dir_all(dir(&f, "journal").join("wb-broken")).unwrap();
    std::fs::write(dir(&f, "journal").join("wb-broken").join(journal::JOURNAL_FILE), "{").unwrap();
    start("wb-broken").await;
    named(&f, "unfinished", &[FIRST, SECOND], &at).await;
    f.click("end").await.unwrap();
    named(&f, "unfinished", &[FIRST, SECOND], &at).await;
    f.finished().await;
}

// Cancelled or ended while a later try was in the middle.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_given_up_later_still_names_them() {
    let (f, at) = gave_way("l6-left-given-up", false).await;
    names(&settle::cancelled(record(&f).await), "stopped", &[FIRST], &at);
    write(&f, FIRST, "别的\n");
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    let mut half = record(&f).await;
    half["notRestored"] = json!([SECOND]);
    let told = settle::cancelled(half);
    names(&told, "unfinished", &[FIRST], &at);
    let said = told["message"].as_str().unwrap();
    assert!(said.contains("还没恢复：说明.txt，") && said.contains("这一轮已经取消"), "which files is not said: {said}");
    assert_eq!(told["notRestored"], json!([SECOND]));
    // At the next start.
    let id = record(&f).await["id"].clone();
    let cancel = move |run: &mut Value| {
        at_work(run);
        run["writeBack"]["id"] = id.clone();
        run["cancelled"] = json!(true);
    };
    f.store(&cancel).await;
    forget(&f).await;
    let held = Unreadable::new(&f.user.join(SECOND));
    f.restart().await;
    drop(held);
    named(&f, "unfinished", &[FIRST], &at).await;
    f.store(&cancel).await;
    forget(&f).await;
    f.restart().await;
    named(&f, "restored", &[FIRST], &at).await;
    assert!(f.said(&at.to_string_lossy()).await, "not said in the session");
    f.finished().await;
}

// Ended right after it gave way, by a start or for a file in use: there is no later record that would say it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_ended_right_away_says_them_in_the_session() {
    for (by_start, in_use) in [(true, false), (false, false), (false, true)] {
        let (f, at) = gave_way(&format!("l6-left-end-{by_start}-{in_use}"), by_start).await;
        if in_use {
            write(&f, FIRST, "别的\n");
            f.faults(busy());
            f.click("publish").await.unwrap_err();
            f.faults(TestHooks::default());
        }
        forget(&f).await;
        f.click("end").await.unwrap();
        named(
            &f,
            if by_start {
                "restored"
            } else if in_use {
                "busy"
            } else {
                "stopped"
            },
            &[FIRST],
            &at,
        )
        .await;
        assert!(f.said(&format!("保留了你的内容：{FIRST}。")).await && f.said(&at.to_string_lossy()).await, "not said in the session");
        f.finished().await;
    }
}

// The folder may never come back: the run ends, and says it all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_ended_while_its_folder_is_away_still_names_them() {
    let (f, at) = gave_way("l6-left-end-away", false).await;
    write(&f, FIRST, "别的\n");
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    forget(&f).await;
    let away = PathBuf::from(format!("{}-away", f.user.display()));
    std::fs::rename(&*f.user, &away).unwrap();
    let ended = f.click("end").await;
    std::fs::rename(&away, &*f.user).unwrap();
    ended.unwrap();
    named(&f, "unfinished", &[FIRST], &at).await;
    assert!(f.said(&at.to_string_lossy()).await, "not said in the session");
    f.finished().await;
}

// Written in the end: what was set aside is still told, and a file that has the member's content now is
// no longer called the user's.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_success_names_what_is_still_true() {
    for how in ["publish", "overwrite", "start"] {
        let (f, at) = gave_way(&format!("l6-left-written-{how}"), false).await;
        if how != "overwrite" {
            write(&f, FIRST, "别的\n");
        }
        forget(&f).await;
        if how == "start" {
            f.cut_off(cut(CrashPoint::AfterOp(0))).await;
            f.store(at_work).await;
            f.restart().await;
        } else if how == "overwrite" {
            let conflicts = record(&f).await["conflicts"].as_array().cloned().unwrap_or_default();
            let mut decisions = Vec::new();
            for row in conflicts {
                let path = row["path"].as_str().unwrap().to_string();
                let seen = f.seen_of(&path).await;
                decisions.push(json!({"path": path, "choice": "useMember", "seen": seen}));
            }
            f.click_overwrite(json!(decisions)).await.unwrap();
        } else {
            f.click(how).await.unwrap();
        }
        assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "成员写的二\r\n".into()), "{how}");
        named(&f, "written", &[], &at).await;
        assert!(f.said(&at.to_string_lossy()).await, "{how}: not said in the session");
        if how == "overwrite" {
            let record = record(&f).await;
            let replaced = PathBuf::from(record["replaced"].as_str().unwrap());
            assert!(record["message"].as_str().unwrap().contains(&*replaced.to_string_lossy()), "{record}");
            assert!(contents(&replaced).iter().any(|(_, bytes)| bytes == "用户写的一\n".as_bytes()));
        }
        f.finished().await;
    }
}

// An undo that gave way is off the record: what it left to the user is not.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_undo_left_to_the_user_stays_on_the_record() {
    for start in [false, true] {
        let f = Fixture::new(&format!("l6-left-undo-{start}")).await;
        f.delivered(two).await;
        f.click("publish").await.unwrap();
        if start {
            f.faults(cut(CrashPoint::AfterOp(0)));
            f.undo().await.unwrap_err();
            write(&f, FIRST, "用户写的一\n");
            f.restart().await;
        } else {
            let first = f.user.join(FIRST);
            let hold = busy().fail_attempt.unwrap();
            f.faults(TestHooks {
                before_move_aside: Some(Arc::new(move |k, _| {
                    if k == 1 {
                        std::fs::write(&first, "用户写的一\n").unwrap();
                    }
                })),
                fail_attempt: Some(Arc::new(move |k, n| if k == 1 { hold(k, n) } else { None })),
                ..Default::default()
            });
            f.undo().await.unwrap_err();
            f.faults(TestHooks::default());
        }
        let record = record(&f).await;
        assert_eq!(
            (&record["state"], &record["undo"], &record["kept"]),
            (&json!("written"), &Value::Null, &json!([FIRST])),
            "{start}: {record}"
        );
        let said = format!("这些文件你在撤销过程中改过，保留了你的内容：{FIRST}。");
        assert!(record["message"].as_str().unwrap().contains(&said), "{start}: {record}");
        f.undo().await.unwrap();
        assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的一\n".into(), "第一版\r\n".into()), "{start}");
        f.finished().await;
    }
}

// The user changed every file, the last of them while the undo was at work: nothing is undone, and that
// is said as well.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_undo_with_nothing_to_do_left_to_the_user_stays_on_the_record() {
    let f = Fixture::new("l6-left-undo-none").await;
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    let (first, second) = (f.user.join(FIRST), f.user.join(SECOND));
    f.faults(TestHooks {
        before_move_aside: Some(Arc::new(move |k, _| {
            if k == 1 {
                std::fs::write(&first, "用户写的一\n").unwrap();
                std::fs::write(&second, "用户写的二\r\n").unwrap();
            }
        })),
        ..Default::default()
    });
    let refused = f.undo().await.unwrap_err();
    f.faults(TestHooks::default());
    let record = record(&f).await;
    assert_eq!(
        (&record["state"], &record["undo"], &record["kept"]),
        (&json!("written"), &Value::Null, &json!([FIRST, SECOND])),
        "{record}"
    );
    let said = format!("这些文件你在撤销过程中改过，保留了你的内容：{FIRST}、{SECOND}。");
    assert!(record["message"].as_str().unwrap().contains(&said) && refused.contains(&said), "{refused}: {record}");
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的一\n".into(), "用户写的二\r\n".into()));
    f.finished().await;
}

// An undo stopped in the middle, the user changed every file, and clicked again: the next one finds
// nothing to put back, and says what the first one left to them.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_cut_off_undo_left_to_the_user_is_told_by_the_next_click() {
    let f = Fixture::new("l6-left-undo-next").await;
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.undo().await.unwrap_err();
    f.faults(TestHooks::default());
    write(&f, FIRST, "用户写的一\n");
    write(&f, SECOND, "用户写的二\r\n");
    let refused = f.undo().await.unwrap_err();
    let record = record(&f).await;
    assert_eq!((&record["state"], &record["undo"]), (&json!("written"), &Value::Null), "{record}");
    assert!(record["kept"].as_array().is_some_and(|kept| kept.contains(&json!(FIRST))), "{record}");
    let said = format!("这些文件你在撤销过程中改过，保留了你的内容：{FIRST}");
    assert!(record["message"].as_str().unwrap().contains(&said) && refused.contains(&said), "{refused}: {record}");
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的一\n".into(), "用户写的二\r\n".into()));
    f.finished().await;
}

// Stopped in the middle, and now it cannot even be begun again: nobody says the folder is as it was, or
// forgets whose journal it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_written_run_that_cannot_be_begun_again_stays_half_written() {
    let f = Fixture::new("l6-left-half").await;
    let run = f.delivered(two).await;
    f.cut_off(cut(CrashPoint::AfterOp(0))).await;
    f.faults(TestHooks::default());
    let before = record(&f).await;
    let mut run = run;
    run["writeBack"] = before.clone();
    for state in ["writing", "unfinished"] {
        run["writeBack"]["state"] = json!(state);
        let told = publish::not_begun(&run, "对不上。");
        assert_eq!((&told["state"], &told["id"]), (&json!("unfinished"), &before["id"]), "{told}");
        assert!(told["message"].as_str().unwrap().contains("停在了半路") && !told.to_string().contains("保持原样"), "{told}");
    }
    git(&f.mirror, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "动过"]).await;
    let refused = f.click("publish").await;
    git(&f.mirror, &["reset", "-q", "--hard", run["originalSha"].as_str().unwrap()]).await;
    assert!(refused.is_err());
    let now = record(&f).await;
    assert_eq!((&now["state"], &now["id"], f.open_journals()), (&json!("unfinished"), &before["id"], 1), "{now}");
    f.click("end").await.unwrap();
    f.finished().await;
}

// Every file that is not back is named, in words and on the record.
#[tokio::test(flavor = "multi_thread")]
async fn every_file_that_cannot_be_read_is_named_however_many() {
    let f = Fixture::new("l6-left-many").await;
    let name = |n: usize| format!("页{n:02}.txt");
    f.delivered(move |c| {
        for n in 0..12 {
            std::fs::write(c.join(name(n)), format!("成员 {n}\n")).unwrap();
        }
    })
    .await;
    let all = |label: &str, said: &str| {
        for n in 0..12 {
            assert!(said.contains(&name(n)), "{label}: {n}: {said}");
        }
    };
    let hold = || (0..12).map(|n| Unreadable::new(&f.user.join(name(n)))).collect::<Vec<_>>();
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    all("half", record(&f).await["message"].as_str().unwrap());
    let held = hold();
    all("end", &f.click("end").await.unwrap_err().message);
    f.click("publish").await.unwrap_err();
    drop(held);
    let now = record(&f).await;
    all("record", now["message"].as_str().unwrap());
    assert_eq!(now["notRestored"].as_array().unwrap().len(), 12, "{now}");
    f.click("publish").await.unwrap();
    let held = hold();
    all("undo", &f.undo().await.unwrap_err());
    drop(held);
    f.finished().await;
}

// The folder cannot be made because a file of that name is there now. No other program is to blame.
#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_that_fails_otherwise_does_not_blame_other_programs() {
    let f = Fixture::new("l6-left-blame").await;
    f.delivered(|c| {
        std::fs::write(c.join(FIRST), "成员写的一\n").unwrap();
        std::fs::create_dir_all(c.join("页/里")).unwrap();
        std::fs::write(c.join("页/里/新.txt"), "新\n").unwrap();
    })
    .await;
    f.cut_off(cut(CrashPoint::AfterDirRecorded)).await;
    f.faults(TestHooks::default());
    std::fs::write(f.user.join("页"), "用户的文件\n").unwrap();
    f.store(at_work).await;
    f.restart().await;
    let now = record(&f).await;
    let said = now["message"].as_str().unwrap();
    assert_eq!((&now["state"], f.open_journals()), (&json!("unfinished"), 1), "{now}");
    assert!(said.contains("可能写了一半") && said.contains(FIRST) && !said.contains("占用"), "{said}");
    let refused = f.click("end").await;
    assert!(refused.is_ok(), "{:?}", refused.err().map(|e| e.message));
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join("页"))), ("别的\n".into(), "用户的文件\n".into()));
    f.finished().await;
}

// The power went while a file was between two names, on a volume where that can take the file. Nobody says
// that all is as before, neither right away nor later.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_power_took_is_named_for_what_it_is() {
    for backup in [true, false] {
        let f = Fixture::new(&format!("l5b-took-{backup}")).await;
        f.delivered(two).await;
        f.cut_off(TestHooks { no_hard_links: true, ..cut(CrashPoint::AfterMovedAside(0)) }).await;
        let open = std::fs::read_dir(dir(&f, "journal")).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(f.user.join(&journal::read(&open).unwrap().ops[0].old)).unwrap();
        if !backup {
            std::fs::remove_file(open.join("pre/0")).unwrap();
        }
        f.store(at_work).await;
        f.restart().await;
        let now = record(&f).await;
        let (key, words) = if backup { ("fromBackup", "之前的备份恢复") } else { ("lost", "没能恢复") };
        let message = now["message"].as_str().unwrap();
        assert_eq!((&now["state"], &now[key]), (&json!("restored"), &json!([FIRST])), "{backup}: {now}");
        assert!(message.contains(words) && message.contains(FIRST) && message.contains("除了下面点名的文件"), "{backup}: {message}");
        assert_eq!(f.user.join(FIRST).exists(), backup);
        assert!(publish::shown(&now).get(key).is_none(), "the contract knows no such field");
        // What is written has the member's content; what is still not there is still said to be lost.
        assert_eq!(f.click("publish").await.is_ok(), backup);
        let later = record(&f).await;
        if backup {
            assert_eq!((&later["state"], later.get(key)), (&json!("written"), None), "{later}");
        } else {
            assert_eq!(later["lost"], json!([FIRST]), "{later}");
            assert!(later["message"].as_str().unwrap().contains(words), "{later}");
        }
        f.finished().await;
    }
}
