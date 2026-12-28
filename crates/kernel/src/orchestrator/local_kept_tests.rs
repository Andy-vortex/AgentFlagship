//! What a write-back or an undo that could not go through says of every single file: put back, kept as
//! the user has it, set aside for them, or not known because it cannot be read now.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::Fixture;
use super::local_settle_tests::cut;
use crate::local::journal;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::{NoRight, Unreadable};

/// Two files, written in this order.
const FIRST: &str = "别的.txt";
const SECOND: &str = "说明.txt";
const NOT_BACK: &str = "还没恢复";
const MAYBE_THEIRS: &str = "它们现在可能是成员写的内容";

fn two(candidate: &Path) {
    std::fs::write(candidate.join(FIRST), "成员写的一\n").unwrap();
    std::fs::write(candidate.join(SECOND), "成员写的二\r\n").unwrap();
}

/// Runs `act` once, before the second file is taken.
fn before_second(act: impl Fn() + Send + Sync + 'static) -> TestHooks {
    let done = Mutex::new(false);
    TestHooks {
        before_move_aside: Some(Arc::new(move |k, _| {
            let mut done = done.lock().unwrap();
            if k == 1 && !*done {
                *done = true;
                act();
            }
        })),
        ..Default::default()
    }
}

impl Fixture {
    fn journals(&self, place: &str) -> PathBuf {
        self.mirror.parent().unwrap().join(place)
    }

    /// The one journal that is open.
    pub(crate) fn journal(&self) -> (PathBuf, journal::Journal) {
        let dir = std::fs::read_dir(self.journals("journal")).unwrap().next().unwrap().unwrap().path();
        let journal = journal::read(&dir).unwrap();
        (dir, journal)
    }

    async fn message(&self) -> String {
        self.run(RUN).await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string()
    }
}

/// As a kernel leaves it that was killed before it could store how the write-back ended.
fn unsaid(run: &mut Value) {
    run["phase"] = json!("PUBLISHING");
    run["settled"] = json!(false);
    let id = run["writeBack"]["id"].clone();
    run["writeBack"] = json!({"id": id, "state": "writing", "at": 1, "message": "", "done": "已写回你的文件夹：改了 2 个文件。"});
}

// A file nobody can read was taken for one the user had changed, and the user was told their folder is
// as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_read_while_a_write_back_gives_way_is_not_said_to_be_the_users() {
    let f = Fixture::new("l6-unread-live").await;
    f.delivered(two).await;
    let held: Arc<Mutex<Option<Unreadable>>> = Arc::default();
    let (keep, first, second) = (held.clone(), f.user.join(FIRST), f.user.join(SECOND));
    f.faults(before_second(move || {
        *keep.lock().unwrap() = Some(Unreadable::new(&first));
        std::fs::write(&second, "用户写的\r\n").unwrap();
    }));
    let refused = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    assert!(refused.message.contains(NOT_BACK) && refused.message.contains(FIRST), "{}", refused.message);
    assert!(refused.message.contains(MAYBE_THEIRS), "{}", refused.message);
    // Of the other one it is known, and said.
    let theirs = format!("这些文件你在写回过程中改过，保留了你的内容：{SECOND}。");
    assert!(refused.message.contains(&theirs) && !refused.message.contains("保持原样"), "{}", refused.message);
    assert!(!refused.message.replace(&theirs, "").contains("改过，"), "{}", refused.message);
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!((&record["state"], &record["notRestored"]), (&json!("unfinished"), &json!([FIRST])), "{record}");
    assert_eq!(f.open_journals(), 1);
    assert!(f.journal().1.is_open(), "the journal was closed");
    *held.lock().unwrap() = None;
    assert_eq!(read(f.user.join(FIRST)), "成员写的一\n");
    assert_eq!(read(f.user.join(SECOND)), "用户写的\r\n");
    // The next look puts it back, and names the one that was kept.
    f.click("end").await.unwrap();
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("别的\n".into(), "用户写的\r\n".into()));
    assert_eq!(f.open_journals(), 0);
    let said = f.message().await;
    assert!(said.contains("保留了你的内容") && said.contains(SECOND) && !said.contains(FIRST), "{said}");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_not_ended_while_a_written_file_cannot_be_read() {
    let f = Fixture::new("l6-unread-end").await;
    let before = contents(&f.user);
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    let held = Unreadable::new(&f.user.join(FIRST));
    let refused = f.click("end").await.unwrap_err();
    assert!(refused.message.contains(NOT_BACK) && refused.message.contains(FIRST), "{}", refused.message);
    assert!(refused.message.contains(MAYBE_THEIRS), "{}", refused.message);
    assert!(!refused.message.contains("保持原样") && !refused.message.contains("改过"), "{}", refused.message);
    assert!(f.open_journals() == 1 && f.journal().1.is_open(), "the journal was closed");
    assert_ne!(f.run(RUN).await.unwrap()["phase"], "ENDED");
    // A start says the same, and goes on trying too.
    f.store(|run| {
        unsaid(run);
        run["cancelled"] = json!(true);
    })
    .await;
    f.restart().await;
    assert!(f.said(MAYBE_THEIRS).await);
    assert!(!f.said("内容都恢复").await && f.journal().1.is_open());
    drop(held);
    assert_eq!(read(f.user.join(FIRST)), "成员写的一\n", "changed while nobody could read it");
    f.restart().await;
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

// Written already and gone when the run is ended: whether the user deleted it or its folder was made anew,
// nobody can tell. Their old one comes back, and they are told how to get rid of it. (One whose turn had not
// come stays deleted: `by_rename::a_file_the_user_deleted_is_not_made_anew` and
// `r7_folder_away::what_the_user_deleted_keeps_nothing_open`.)
#[tokio::test(flavor = "multi_thread")]
async fn a_written_file_that_is_gone_comes_back_and_is_named() {
    let f = Fixture::new("l6-deleted").await;
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    std::fs::remove_file(f.user.join(FIRST)).unwrap();
    f.click("end").await.unwrap();
    assert_eq!(read(f.user.join(FIRST)), "别的\n");
    assert_eq!((read(f.user.join(SECOND)), f.open_journals()), ("第一版\r\n".into(), 0));
    let said = f.message().await;
    let named = format!("这些文件中途不见了，已经用动手之前的备份恢复成原来的内容，那一刻刚存的改动可能不在里面：{FIRST}。");
    assert!(said.contains(&named) && said.contains("如果是你自己删的，可以再删一次"), "{said}");
    assert!(!said.contains("保留了你的内容") && !said.contains(SECOND), "{said}");
    f.finished().await;
}

// An unreadable file may be the member's: the undo does not go on without it and call it the user's.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_waits_for_a_file_that_cannot_be_read() {
    let f = Fixture::new("l6-unread-undo").await;
    let before = contents(&f.user);
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    let held = Unreadable::new(&f.user.join(FIRST));
    let refused = f.undo().await.unwrap_err();
    // What keeps it from being read is another program on Windows, and a missing right elsewhere.
    let why = if cfg!(windows) { "读不了" } else { "系统不让程序读取“别的.txt”。多半是没有权限" };
    assert!(refused.contains(FIRST) && refused.contains(why) && !refused.contains("改过"), "{refused}");
    drop(held);
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "成员写的二\r\n".into()));
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

// Saved over while the write-back was at work: every such file is named, none is called unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn files_the_user_changed_while_it_was_written_are_named() {
    let f = Fixture::new("l6-kept-live").await;
    f.delivered(two).await;
    let (first, second) = (f.user.join(FIRST), f.user.join(SECOND));
    f.faults(before_second(move || {
        std::fs::write(&first, "用户写的一\n").unwrap();
        std::fs::write(&second, "用户写的二\r\n").unwrap();
    }));
    let refused = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的一\n".into(), "用户写的二\r\n".into()));
    let said = "这些文件你在写回过程中改过，保留了你的内容：别的.txt";
    assert!(refused.message.contains(said) && refused.message.contains("- 说明.txt：你也改了它"), "{}", refused.message);
    assert!(!refused.message.contains("保持原样"), "{}", refused.message);
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert!(record["kept"].as_array().unwrap().contains(&json!(FIRST)), "{record}");
    assert_eq!((&record["state"], f.open_journals()), (&json!("conflict"), 0));
    // The same when the run was cancelled meanwhile.
    let cancelled = crate::local::settle::cancelled(record);
    let told = cancelled["message"].as_str().unwrap();
    assert!(told.contains(said) && !told.contains("保持原样"), "{told}");
    f.finished().await;
}

// The power went after the journal was closed, or filed, and before the run was told: a later start still
// knows every name.
#[tokio::test(flavor = "multi_thread")]
async fn names_are_not_lost_between_the_journal_and_the_run() {
    for filed in [false, true] {
        for cancelled in [false, true] {
            let label = format!("{filed}-{cancelled}");
            let f = Fixture::new(&format!("l6-names-{label}")).await;
            f.delivered(two).await;
            f.cut_off(cut(CrashPoint::BeforeFinish)).await;
            f.store(|run| {
                unsaid(run);
                run["cancelled"] = json!(cancelled);
            })
            .await;
            std::fs::write(f.user.join(FIRST), "用户写的\n").unwrap();
            let id = f.run(RUN).await.unwrap()["writeBack"]["id"].as_str().unwrap().to_string();
            f.restart().await;
            assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的\n".into(), "第一版\r\n".into()));
            // As it was before the run was told.
            if !filed {
                std::fs::rename(f.journals("history").join(&id), f.journals("journal").join(&id)).unwrap();
            }
            let sid = f.session.clone();
            f.state
                .db
                .call(move |conn| Ok(conn.execute("DELETE FROM messages WHERE type = 'SYSTEM_EVENT' AND session_id = ?1", [sid])?))
                .await
                .unwrap();
            f.store(|run| {
                run["writeBack"]["id"] = json!(id);
                unsaid(run);
            })
            .await;
            f.restart().await;
            let record = f.run(RUN).await.unwrap()["writeBack"].clone();
            let said = record["message"].as_str().unwrap();
            assert!(said.contains("保留了你的内容：别的.txt。"), "{label}: {said}");
            assert_eq!((&record["state"], &record["kept"]), (&json!("restored"), &json!([FIRST])), "{label}");
            assert_eq!(f.open_journals(), 0, "{label}");
            if cancelled {
                assert!(f.said("保留了你的内容：别的.txt。").await, "{label}: not told");
            }
            f.finished().await;
        }
    }
}

/// Cut off while the second file was set aside; the user then wrote into that very file and put their old
/// one back in its place.
async fn set_aside(f: &Fixture) -> String {
    let (_, journal) = f.journal();
    let aside = f.user.join(&journal.ops[1].old);
    assert_eq!(read(aside.clone()), "第一版\r\n");
    std::fs::write(&aside, "用户写进去的\r\n").unwrap();
    std::fs::write(f.user.join(SECOND), "第一版\r\n").unwrap();
    journal.id
}

// Carried through, but something of the user's had to make room: they are told where it is.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_set_aside_is_told_when_the_write_back_is_carried_through() {
    for (label, again) in [("start", false), ("filed", true), ("click", false)] {
        let f = Fixture::new(&format!("l6-rescued-{label}")).await;
        f.delivered(two).await;
        f.cut_off(cut(CrashPoint::AfterMovedAside(1))).await;
        f.faults(TestHooks::default());
        let id = set_aside(&f).await;
        if label == "click" {
            f.click("publish").await.unwrap();
        } else {
            f.store(unsaid).await;
            if again {
                // Another start before the run was told.
                crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
                f.store(unsaid).await;
            }
            f.restart().await;
        }
        assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "成员写的二\r\n".into()), "{label}");
        let run = f.run(RUN).await.unwrap();
        let record = &run["writeBack"];
        assert_eq!((&record["state"], &run["phase"]), (&json!("written"), &json!("PUBLISHED")), "{label}: {record}");
        let at = PathBuf::from(record["rescued"][0].as_str().unwrap_or_else(|| panic!("{label}: {record}")));
        assert_eq!(read(at.clone()), "用户写进去的\r\n", "{label}");
        assert!(at.starts_with(f.journals("history").join(id)), "{label}: {}", at.display());
        let said = record["message"].as_str().unwrap();
        assert!(said.contains("另外存了一份") && said.contains(&*at.to_string_lossy()) && said.contains(SECOND), "{label}: {said}");
        f.finished().await;
    }
}

// The same for an undo: what was kept or set aside is told although nothing came of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_gave_way_names_the_files_too() {
    let f = Fixture::new("l6-kept-undo").await;
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    let first = f.user.join(FIRST);
    // The first file is put back already when the user saves it, and then the second cannot be moved.
    let hooks = before_second(move || std::fs::write(&first, "用户写的\n").unwrap());
    f.faults(TestHooks {
        fail_attempt: Some(Arc::new(|k, _| (k == 1).then(|| std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 16 })))),
        ..hooks
    });
    let refused = f.undo().await.unwrap_err();
    f.faults(TestHooks::default());
    assert!(refused.contains("这些文件你在撤销过程中改过，保留了你的内容：别的.txt。"), "{refused}");
    assert!(!refused.contains("保持原样"), "{refused}");
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的\n".into(), "成员写的二\r\n".into()));
    f.finished().await;
}

// Several of them at once, more than a sentence would list.
#[tokio::test(flavor = "multi_thread")]
async fn every_kept_file_is_named_however_many() {
    let f = Fixture::new("l6-kept-many").await;
    let name = |n: usize| format!("页{n:02}.txt");
    f.delivered(move |c| {
        for n in 0..12 {
            std::fs::write(c.join(name(n)), format!("成员 {n}\n")).unwrap();
        }
    })
    .await;
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    for n in 0..12 {
        std::fs::write(f.user.join(name(n)), "用户\n").unwrap();
    }
    f.click("end").await.unwrap();
    let said = f.message().await;
    for n in 0..12 {
        assert!(said.contains(&name(n)), "{n}: {said}");
        assert_eq!(read(f.user.join(name(n))), "用户\n");
    }
    f.finished().await;
}

// Nothing of the user's is in the way: nobody is told of files that were kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_write_back_names_nothing_as_kept() {
    let f = Fixture::new("l6-kept-none").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert!(record.get("kept").is_none() && record.get("rescued").is_none(), "{record}");
    assert!(!f.message().await.contains("保留了你的内容"));
    f.finished().await;
}

// Whether the user changed it is not known, so it is not known whether the write-back may go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_does_not_give_up_a_write_back_for_a_file_that_cannot_be_read() {
    let f = Fixture::new("l6-unread-start").await;
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::AfterOp(0))).await;
    f.store(unsaid).await;
    let held = Unreadable::new(&f.user.join(SECOND));
    f.restart().await;
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!((&record["state"], &record["notRestored"]), (&json!("unfinished"), &json!([SECOND])), "{record}");
    assert!(record["message"].as_str().unwrap().contains(MAYBE_THEIRS), "{record}");
    assert!(f.journal().1.is_open());
    drop(held);
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "第一版\r\n".into()));
    f.restart().await;
    assert_eq!(read(f.user.join(SECOND)), "成员写的二\r\n");
    assert_eq!((&f.run(RUN).await.unwrap()["phase"], f.open_journals()), (&json!("PUBLISHED"), 0));
    f.finished().await;
}

// Held before anything was written, or right before its turn: told as open in another program, never as
// changed, for which the user would be asked to give their version up. Unix has no such lock: there the
// file is one without any right, and what is told is that.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_another_program_holds_is_not_a_conflict() {
    for early in [true, false] {
        let f = Fixture::new(&format!("l6-unread-busy-{early}")).await;
        let before = contents(&f.user);
        f.delivered(two).await;
        let held: Arc<Mutex<Option<Unreadable>>> = Arc::default();
        if early {
            *held.lock().unwrap() = Some(Unreadable::new(&f.user.join(SECOND)));
        } else {
            let (keep, second) = (held.clone(), f.user.join(SECOND));
            f.faults(TestHooks {
                before_move_aside: Some(Arc::new(move |k, _| {
                    let mut keep = keep.lock().unwrap();
                    if k == 0 && keep.is_none() {
                        *keep = Some(Unreadable::new(&second));
                    }
                })),
                ..Default::default()
            });
        }
        let refused = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        *held.lock().unwrap() = None;
        let record = f.run(RUN).await.unwrap()["writeBack"].clone();
        if cfg!(windows) {
            assert_eq!((&record["state"], &record["busy"]), (&json!("busy"), &json!([SECOND])), "{early}: {record}");
        } else {
            told_as_no_right(&record, early);
        }
        assert!(!refused.message.contains("你也改了它"), "{early}: {}", refused.message);
        assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{early}");
        f.finished().await;
    }
}

fn told_as_no_right(record: &Value, early: bool) {
    let said = record["message"].as_str().unwrap();
    assert_eq!((&record["state"], record.get("busy"), record.get("conflicts")), (&json!("failed"), None, None), "{early}: {record}");
    // Right before its turn the first file had been written, and was put back: that is said, and which one it was.
    let begins = if early {
        "没有写回，你的文件夹保持原样。"
    } else {
        "没有写回。已经写进去的，内容都恢复成写回之前的了：别的.txt（内容以外的，如修改时间、单独设的访问规则、附加数据流或扩展属性、压缩标记，不一定还在）。"
    };
    let code = if cfg!(windows) { "ERROR_ACCESS_DENIED(5)" } else { "EACCES(13)" };
    assert!(
        said.starts_with(&format!("{begins}系统不让程序读取“说明.txt”。多半是没有权限（错误码 {code}）：请检查它和所在文件夹的权限")),
        "{early}: {said}"
    );
    assert!(said.contains("设了“拒绝”的要去掉；属于别的用户时，请那个用户或管理员来改。"), "{early}: {said}");
    assert!(!said.contains("只读") && !said.contains("其他程序") && !said.contains("改过"), "{early}: {said}");
}

// Without the right to read it, before anything was written or right before its turn: neither read-only
// nor open anywhere, and nothing of the write-back stays behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_user_may_not_read_is_told_as_that() {
    for early in [true, false] {
        let f = Fixture::new(&format!("l6-no-right-{early}")).await;
        let before = contents(&f.user);
        f.delivered(two).await;
        let denied: Arc<Mutex<Option<NoRight>>> = Arc::default();
        if early {
            *denied.lock().unwrap() = Some(NoRight::new(&f.user.join(SECOND)));
        } else {
            let (keep, second) = (denied.clone(), f.user.join(SECOND));
            f.faults(TestHooks {
                before_move_aside: Some(Arc::new(move |k, _| {
                    let mut keep = keep.lock().unwrap();
                    if k == 0 && keep.is_none() {
                        *keep = Some(NoRight::new(&second));
                    }
                })),
                ..Default::default()
            });
        }
        let refused = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        assert!(denied.lock().unwrap().take().is_some(), "{early}: the right was never taken away");
        let record = f.run(RUN).await.unwrap()["writeBack"].clone();
        told_as_no_right(&record, early);
        assert_eq!(refused.code, Some("WRITEBACK_FAILED"), "{early}: {}", refused.message);
        assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{early}");
        f.click("publish").await.unwrap();
        assert_eq!(read(f.user.join(SECOND)), "成员写的二\r\n", "{early}");
        f.finished().await;
    }
}

// The click itself finds what the last try left: the names of that one are told with the new one.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_click_tells_what_the_last_try_kept() {
    let f = Fixture::new("l6-kept-again").await;
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    std::fs::write(f.user.join(FIRST), "用户写的\n").unwrap();
    let refused = f.click("publish").await.unwrap_err();
    assert!(refused.message.contains("保留了你的内容：别的.txt。"), "{}", refused.message);
    assert!(refused.message.contains("- 别的.txt：你也改了它"), "{}", refused.message);
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("用户写的\n".into(), "第一版\r\n".into()));
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!((&record["state"], &record["kept"]), (&json!("conflict"), &json!([FIRST])), "{record}");
    f.finished().await;
}

// All the way through a click: while it is written the user deletes the first file, which is written already, and
// the second one. The first is put back, and that is said, now and later.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_was_put_back_in_a_first_try_is_named_at_the_end() {
    for no_hard_links in [false, true] {
        let f = Fixture::new(&format!("l5b-again-{no_hard_links}")).await;
        f.delivered(two).await;
        let (first, second) = (f.user.join(FIRST), f.user.join(SECOND));
        f.faults(TestHooks {
            no_hard_links,
            ..before_second(move || {
                std::fs::remove_file(&first).unwrap();
                std::fs::remove_file(&second).unwrap();
            })
        });
        let refused = f.click("publish").await.unwrap_err().message;
        f.faults(TestHooks { no_hard_links, ..Default::default() });
        assert_eq!((read(f.user.join(FIRST)), f.user.join(SECOND).exists(), f.open_journals()), ("别的\n".into(), false, 0));
        let named = |said: &str| said.contains(FIRST) && said.contains("可以再删一次") && !said.contains("保持原样");
        assert!(named(&refused), "{refused}");
        let again = f.click("publish").await.unwrap_err().message;
        assert!(named(&again), "{again}");
        f.click("end").await.unwrap();
        assert!(named(&f.message().await), "{}", f.message().await);
        f.finished().await;
    }
}

// An undo that had changed a file, and changed it back, does not say either that it did nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_taken_back_says_what_it_had_done() {
    let f = Fixture::new("l5b-undo-back").await;
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    f.faults(TestHooks {
        fail_attempt: Some(Arc::new(|k, _| (k == 1).then(|| std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 16 })))),
        ..Default::default()
    });
    let refused = f.undo().await.unwrap_err();
    f.faults(TestHooks::default());
    assert!(
        refused.contains("没有撤销。已经换回去的，又都退回到撤销之前的状态了：别的.txt（") && !refused.contains("保持原样"),
        "{refused}"
    );
    assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "成员写的二\r\n".into()));
    f.undo().await.unwrap();
    f.finished().await;
}

// The user wrote in the first file while the undo was at the second one, which cannot be had. Where the old version is,
// is told of the place where it stays: the next undo files what is left of this one.
#[tokio::test(flavor = "multi_thread")]
async fn the_copy_that_an_undo_without_result_names_is_still_there_after_the_next_one() {
    let f = Fixture::new("lp1r-undo-copy").await;
    f.delivered(two).await;
    f.click("publish").await.unwrap();
    let first = f.user.join(FIRST);
    f.faults(TestHooks {
        fail_attempt: Some(Arc::new(move |k, _| {
            (k == 1).then(|| {
                std::fs::write(&first, "用户写的\n").unwrap();
                std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 16 })
            })
        })),
        ..Default::default()
    });
    let refused = f.undo().await.unwrap_err();
    f.faults(TestHooks::default());
    let (_, named) = refused.split_once(&format!("“{FIRST}”的在“")).unwrap_or_else(|| panic!("{refused}"));
    let copy = PathBuf::from(named.split_once('”').unwrap().0);
    assert_eq!(read(copy.clone()), "成员写的一\n", "{refused}");
    f.undo().await.unwrap();
    assert!(copy.is_file(), "moved since it was named: {refused}");
    assert_eq!((read(f.user.join(FIRST)), read(copy)), ("用户写的\n".into(), "成员写的一\n".into()));
    f.finished().await;
}

// Another journal cannot be ended, and this run's own one was, just now: with the other one it is told what became
// of this one, which is filed and on no record yet.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_own_journal_came_to_is_told_when_another_one_is_stuck() {
    let f = Fixture::new("l5b-other-stuck").await;
    f.delivered(two).await;
    f.cut_off(cut(CrashPoint::BeforeFinish)).await;
    f.faults(TestHooks::default());
    // One file for each: the other journal is of a run that nobody wants any more.
    let (dir, mut own) = f.journal();
    let mut other = own.clone();
    (other.id, other.ops) = ("wb-000000000000000000000001".into(), vec![own.ops.remove(1)]);
    let other_dir = f.journals("journal").join(&other.id);
    let op = &mut other.ops[0];
    for image in [&mut op.pre, &mut op.post].into_iter().flatten() {
        let folder = image.split_once('/').unwrap().0.to_string();
        std::fs::create_dir_all(other_dir.join(&folder)).unwrap();
        std::fs::copy(dir.join(&*image), other_dir.join(&folder).join("0")).unwrap();
        *image = format!("{folder}/0");
    }
    journal::write(&other_dir, &other).unwrap();
    journal::write(&dir, &own).unwrap();
    assert_eq!((own.ops[0].path.as_str(), other.ops[0].path.as_str(), f.open_journals()), (FIRST, SECOND, 2));
    std::fs::remove_file(f.user.join(FIRST)).unwrap();
    let held = Unreadable::new(&f.user.join(SECOND));
    let refused = f.click("publish").await.unwrap_err().message;
    drop(held);
    assert_eq!((read(f.user.join(FIRST)), f.open_journals()), ("别的\n".into(), 1), "{refused}");
    assert!(refused.contains(MAYBE_THEIRS) && refused.contains(SECOND), "{refused}");
    let named = |said: &str| said.contains(FIRST) && said.contains("可以再删一次") && !said.contains("保持原样");
    assert!(named(&refused), "{refused}");
    assert!(named(&f.message().await), "{}", f.message().await);
    f.finished().await;
}

// The last try had put the file of the user back from the backup; this one has undone it. Then only that is told.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_undo_wrote_is_not_told_as_what_the_last_try_left() {
    for no_hard_links in [false, true] {
        let f = Fixture::new(&format!("l5b-undo-over-{no_hard_links}")).await;
        let before = contents(&f.user);
        f.delivered(two).await;
        f.click("publish").await.unwrap();
        f.faults(TestHooks { no_hard_links, ..cut(CrashPoint::AfterOp(0)) });
        f.undo().await.unwrap_err();
        f.faults(TestHooks { no_hard_links, ..Default::default() });
        std::fs::remove_file(f.user.join(FIRST)).unwrap();
        f.undo().await.unwrap();
        assert_eq!(contents(&f.user), before);
        let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
        let said = undo["message"].as_str().unwrap();
        assert!(said.contains("2 个文件恢复成写回之前的内容"), "{said}");
        assert!(!said.contains("恢复成原来的内容") && !said.contains("可以再删一次"), "{said}");
        f.finished().await;
    }
}

// The last try had put a file back that the user had deleted, and this one is refused: both are told, now, and by the
// record from then on.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_is_refused_tells_what_the_last_try_did_too() {
    for no_hard_links in [false, true] {
        let f = Fixture::new(&format!("l5b-undo-refused-{no_hard_links}")).await;
        let before = contents(&f.user);
        f.delivered(two).await;
        f.click("publish").await.unwrap();
        f.faults(TestHooks { no_hard_links, ..cut(CrashPoint::AfterOp(0)) });
        f.undo().await.unwrap_err();
        std::fs::remove_file(f.user.join(FIRST)).unwrap();
        let busy = |k, _| (k == 1).then(|| std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 16 }));
        f.faults(TestHooks { no_hard_links, fail_attempt: Some(Arc::new(busy)), ..Default::default() });
        let refused = f.undo().await.unwrap_err();
        f.faults(TestHooks { no_hard_links, ..Default::default() });
        assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), ("成员写的一\n".into(), "成员写的二\r\n".into()));
        let named = |said: &str| said.contains(FIRST) && said.contains("可以再删一次") && !said.contains("保持原样");
        assert!(refused.contains("没有撤销") && named(&refused), "{refused}");
        let record = f.run(RUN).await.unwrap()["writeBack"].clone();
        assert_eq!((&record["undo"], &record["fromBackup"]), (&Value::Null, &json!([FIRST])), "{record}");
        f.undo().await.unwrap();
        assert_eq!(contents(&f.user), before);
        f.finished().await;
    }
}

// The last try had to give way and set something of the user's aside. The one that is carried out says where it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_is_carried_out_says_what_the_last_try_set_aside() {
    for no_hard_links in [false, true] {
        let f = Fixture::new(&format!("l5b-undo-aside-{no_hard_links}")).await;
        f.delivered(two).await;
        f.click("publish").await.unwrap();
        f.faults(TestHooks { no_hard_links, ..cut(CrashPoint::AfterMovedAside(1)) });
        f.undo().await.unwrap_err();
        f.faults(TestHooks { no_hard_links, ..Default::default() });
        // Into the very file that was moved aside, by a program that still had it open; and one saved anew.
        let (_, journal) = f.journal();
        std::fs::write(f.user.join(&journal.ops[1].old), "用户写进去的\r\n").unwrap();
        std::fs::write(f.user.join(SECOND), "成员写的二\r\n").unwrap();
        std::fs::write(f.user.join(FIRST), USERS).unwrap();
        f.undo().await.unwrap();
        assert_eq!((read(f.user.join(FIRST)), read(f.user.join(SECOND))), (USERS.into(), "第一版\r\n".into()));
        let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
        let at = PathBuf::from(undo["rescued"][0].as_str().unwrap_or_else(|| panic!("{undo}")));
        assert_eq!(read(at.clone()), "用户写进去的\r\n");
        assert!(undo["message"].as_str().unwrap().contains(&*at.to_string_lossy()), "{undo}");
        f.finished().await;
    }
}

/// What the user does to a file of theirs while an undo is under way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Nothing,
    Saves(&'static str),
    Deletes(&'static str),
}

const USERS: &str = "用户写的\n";

impl Does {
    fn to(self, folder: &Path) {
        match self {
            Does::Nothing => {}
            Does::Saves(name) => std::fs::write(folder.join(name), USERS).unwrap(),
            // It may be under another name just then.
            Does::Deletes(name) => drop(std::fs::remove_file(folder.join(name))),
        }
    }
}

/// All that is wrong with what an undo says, `said`, of a folder that was `was` when it was clicked on. `undone`:
/// it says that it was carried out.
fn untrue(folder: &Path, was: &[Option<String>; 2], does: Does, undone: bool, said: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    let files = [(FIRST, "别的\n", "成员写的一\n"), (SECOND, "第一版\r\n", "成员写的二\r\n")];
    for ((name, before, member), was) in files.into_iter().zip(was) {
        let now = std::fs::read_to_string(folder.join(name)).ok();
        let named = said.contains(name);
        match now.as_deref() {
            Some(now) if now == before || now == member => {}
            Some(USERS) if does == Does::Saves(name) => {}
            None if does == Does::Deletes(name) => {}
            other => wrong.push(format!("{name} is neither of the versions: {other:?}")),
        }
        if does == Does::Saves(name) && now.as_deref() != Some(USERS) {
            wrong.push(format!("{name}: what the user saved is gone"));
        }
        if undone && now.as_deref() == Some(before) && named && said.contains("可以再删一次") {
            wrong.push(format!("{name} is told as the last try left it"));
        }
        let as_said = now.as_deref() == Some(if undone { before } else { member });
        if !as_said && !named {
            wrong.push(format!("{name} is {now:?}, and is not named"));
        }
        if !undone && now != *was && !named {
            wrong.push(format!("{name} was touched, and is not named"));
        }
        if said.contains("保持原样") && now != *was {
            wrong.push(format!("{name} is said to be as it was"));
        }
    }
    let temps = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned());
    wrong.extend(temps.filter(|name| name.starts_with(".agentoffice") && !said.contains(name)).map(|name| format!("{name} is left")));
    wrong
}

// An undo that is cut off at any step, with and without hard links, and the user at work on one of the files before the
// next click: no file ends up as something that nobody wrote, none is said to be back that is not, and every one that is
// neither as the undo wants it nor as it was is named.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_says_what_became_of_every_file_whatever_came_between() {
    let mut cases = Vec::new();
    for no_hard_links in [false, true] {
        for point in [
            CrashPoint::AfterStaged(0),
            CrashPoint::AfterMovedAside(0),
            CrashPoint::AfterPlaced(0),
            CrashPoint::AfterOp(0),
            CrashPoint::AfterMovedAside(1),
            CrashPoint::BeforeFinish,
        ] {
            for does in [Does::Nothing, Does::Saves(FIRST), Does::Deletes(FIRST), Does::Saves(SECOND), Does::Deletes(SECOND)] {
                cases.push((no_hard_links, point, does));
            }
        }
    }
    let look = |folder: &Path| [FIRST, SECOND].map(|name| std::fs::read_to_string(folder.join(name)).ok());
    let one = move |n: usize, no_hard_links: bool, point: CrashPoint, does: Does| async move {
        let label = format!("no links {no_hard_links} {point:?} {does:?}");
        let f = Fixture::new(&format!("l5b-undo-truth-{n}")).await;
        f.delivered(two).await;
        f.click("publish").await.unwrap();
        f.faults(TestHooks { no_hard_links, ..cut(point) });
        let mut wrong = Vec::new();
        assert!(!f.undo().await.unwrap_err().contains("保持原样"), "{label}");
        f.faults(TestHooks { no_hard_links, ..Default::default() });
        does.to(&f.user);
        for click in 0..2 {
            let was = look(&f.user);
            let came = f.undo().await;
            let (undone, said) = match &came {
                Ok(_) => (true, f.run(RUN).await.unwrap()["writeBack"]["undo"]["message"].as_str().unwrap().to_string()),
                Err(why) => (false, why.clone()),
            };
            let found = untrue(&f.user, &was, does, undone, &said);
            if !found.is_empty() {
                wrong.push(format!("{label}, click {click}: {found:?}\n   {said}"));
            }
            if undone {
                break;
            }
        }
        if f.open_journals() != 0 {
            wrong.push(format!("{label}: still open"));
        }
        f.finished().await;
        wrong
    };
    let mut wrong = Vec::new();
    for (at, some) in cases.chunks(6).enumerate() {
        let all = some.iter().enumerate().map(|(n, &(links, point, does))| one(at * 6 + n, links, point, does));
        wrong.extend(futures_util::future::join_all(all).await.into_iter().flatten());
    }
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}
