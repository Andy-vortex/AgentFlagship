//! What the user is told when a file of a write-back or an undo is open in another program, or not theirs to
//! replace: which one, what helps, and what every file is now. Real locks and rights, so only on Windows.

use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::local_publish_tests::{RUN, contents};
use super::local_run_tests::Fixture;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::{NoRight, test_dir};

const CLOSE: &str = "请关掉正在用这些文件的程序；没有读写权限的，请先加上权限。";

/// `sub/` has a.txt, b.txt and c.txt, all changed by the member.
async fn fixture(label: &str) -> Fixture {
    with_more(label, "").await
}

/// The same, and `more` is new.
async fn with_more(label: &str, more: &'static str) -> Fixture {
    let user = test_dir(&format!("{label}-user"));
    std::fs::create_dir(user.join("sub")).unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(user.join(format!("sub/{name}.txt")), format!("old {name}")).unwrap();
    }
    let f = Fixture::of(label, user).await;
    let member = move |candidate: &Path| {
        if !more.is_empty() {
            std::fs::write(candidate.join(more), "new file").unwrap();
        }
        for name in ["a", "b", "c"] {
            std::fs::write(candidate.join(format!("sub/{name}.txt")), format!("new {name}")).unwrap();
        }
    };
    f.delivered(member).await;
    f
}

/// What is in the files, as `a=old`.
fn sub(f: &Fixture) -> String {
    let all = contents(&f.user).into_iter().filter(|(path, _)| path.starts_with("sub/"));
    all.map(|(path, bytes)| {
        format!("{}={}", path[4..].trim_end_matches(".txt"), String::from_utf8_lossy(&bytes).split(' ').next().unwrap())
    })
    .collect::<Vec<_>>()
    .join(" ")
}

const BEFORE: &str = "a=old b=old c=old";
const AFTER: &str = "a=new b=new c=new";

fn on(no_hard_links: bool, crash: Option<CrashPoint>) -> TestHooks {
    TestHooks { no_hard_links, crash, ..Default::default() }
}

/// A program that can write in it and lets others do anything.
fn open(path: &Path) -> File {
    OpenOptions::new().append(true).share_mode(7).open(path).unwrap()
}

/// The new content that waits beside a file.
fn staged(f: &Fixture) -> PathBuf {
    let ours = |path: &PathBuf| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".agentoffice-"));
    std::fs::read_dir(f.user.join("sub")).unwrap().map(|entry| entry.unwrap().path()).find(ours).unwrap()
}

async fn message(f: &Fixture) -> String {
    f.run(RUN).await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string()
}

// Everything is written but the end, and the user does not want it: the ones that nobody has open are taken back at
// once, and as often as they ask they are told which one is in the way.
#[tokio::test(flavor = "multi_thread")]
async fn one_open_file_is_named_and_keeps_no_other_from_being_taken_back() {
    for no_hard_links in [false, true] {
        let f = fixture("lw1-end").await;
        f.faults(on(no_hard_links, Some(CrashPoint::AfterPlaced(2))));
        f.click("publish").await.unwrap_err();
        f.faults(on(no_hard_links, None));
        let program = open(&f.user.join("sub/c.txt"));
        for time in 1..=2 {
            let refused = f.click("end").await.unwrap_err().message;
            assert!(refused.contains("现在还不能结束这一轮") && refused.contains(CLOSE), "{no_hard_links} {time}: {refused}");
            assert!(refused.contains("：sub/c.txt") && !refused.contains("sub/a.txt"), "{no_hard_links} {time}: {refused}");
            assert!(refused.contains("这次写回要动的其他文件，内容都和写回之前一样。"), "{no_hard_links} {time}: {refused}");
            for name in ["a", "b"] {
                let now = std::fs::read(f.user.join(format!("sub/{name}.txt"))).unwrap();
                assert_eq!(now, format!("old {name}").as_bytes(), "{no_hard_links} {time}");
            }
        }
        drop(program);
        f.click("end").await.unwrap();
        assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0), "{no_hard_links}");
        f.finished().await;
    }
}

// Stopped in the middle, and what waits beside the second file is open: one is written, one is not, one waits. The
// user is told so of each, by a click, by the next one and by a start.
#[tokio::test(flavor = "multi_thread")]
async fn what_every_file_is_now_is_said_while_one_is_in_the_way() {
    for no_hard_links in [false, true] {
        let f = with_more("lw1-each", "sub/0.txt").await;
        f.faults(on(no_hard_links, Some(CrashPoint::AfterStaged(2))));
        f.click("publish").await.unwrap_err();
        f.faults(on(no_hard_links, None));
        assert_eq!(std::fs::read(f.user.join("sub/a.txt")).unwrap(), b"new a");
        let program = open(&staged(&f));
        for way in ["click", "again", "start"] {
            let said = if way == "start" {
                f.restart().await;
                message(&f).await
            } else {
                f.click("publish").await.unwrap_err().message
            };
            for part in [
                "写回中途出了问题，没有做完，过程都记下来了。这些文件旁边的临时文件还没收拾掉：sub/b.txt。",
                CLOSE,
                "这些文件现在是成员写的版本：sub/0.txt、sub/a.txt。这次写回要动的其他文件，内容都和写回之前一样。",
                "写回之前的那份还在：“sub/a.txt”的在“",
            ] {
                assert!(said.contains(part), "{no_hard_links} {way}, not said: {part}\n{said}");
            }
            // For the words only.
            let run = f.run(RUN).await.unwrap();
            assert_eq!(run["writeBack"]["restAsBefore"], json!(true));
            assert!(super::delivery::live(&run).await["writeBack"].get("restAsBefore").is_none());
        }
        f.faults(on(no_hard_links, None));
        drop(program);
        f.click("publish").await.unwrap();
        assert_eq!((sub(&f), f.open_journals()), (format!("0=new {AFTER}"), 0), "{no_hard_links}");
        assert!(f.run(RUN).await.unwrap()["writeBack"].get("restAsBefore").is_none());
        f.finished().await;
    }
}

// The same for an undo.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_names_the_file_that_is_in_the_way_too() {
    for no_hard_links in [false, true] {
        let f = fixture("lw1-undo").await;
        f.faults(on(no_hard_links, None));
        f.click("publish").await.unwrap();
        f.faults(on(no_hard_links, Some(CrashPoint::AfterStaged(1))));
        f.undo().await.unwrap_err();
        f.faults(on(no_hard_links, None));
        let program = open(&staged(&f));
        for time in 1..=2 {
            // Of the next try, which looks at what the last one left first.
            let said = f.undo().await.unwrap_err();
            for part in [
                "这些文件旁边的临时文件还没收拾掉：sub/b.txt。",
                CLOSE,
                "这些文件现在是写回之前的内容：sub/a.txt。这次撤销要动的其他文件，内容都和撤销之前一样。",
            ] {
                assert!(said.contains(part), "{no_hard_links} {time}, not said: {part}\n{said}");
            }
        }
        f.restart().await;
        let told = f.run(RUN).await.unwrap()["writeBack"]["undo"]["message"].as_str().unwrap().to_string();
        assert!(told.contains("还没收拾掉：sub/b.txt。") && told.contains(CLOSE), "{no_hard_links}: {told}");
        f.faults(on(no_hard_links, None));
        drop(program);
        // The file itself: nothing is known of it but that it is not done, and it is not said to be the member's.
        let program = shut(&f.user.join("sub/b.txt"));
        let said = f.undo().await.unwrap_err();
        assert!(said.contains("撤销还没做完：sub/b.txt。") && said.contains(CLOSE), "{no_hard_links}: {said}");
        assert!(!said.contains("可能是成员写的") && !said.contains("还没恢复"), "{no_hard_links}: {said}");
        drop(program);
        f.undo().await.unwrap();
        assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0), "{no_hard_links}");
        f.finished().await;
    }
}

/// A program that lets nobody else have the file at all.
fn shut(path: &Path) -> File {
    OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

// Two that cannot even be read, one behind the other, and one that can: nobody has to click again to hear of the next.
#[tokio::test(flavor = "multi_thread")]
async fn every_file_that_is_in_the_way_is_named_at_once() {
    const ALL: [&str; 3] = ["sub/a.txt", "sub/b.txt", "sub/c.txt"];
    for no_hard_links in [false, true] {
        for written in ALL {
            let context = format!("no links {no_hard_links}, {written} written in");
            let f = fixture("lp1-all").await;
            f.faults(on(no_hard_links, None));
            let in_use = || ALL.map(|rel| if rel == written { open(&f.user.join(rel)) } else { shut(&f.user.join(rel)) });
            let programs = in_use();
            f.click("publish").await.unwrap_err();
            let record = f.run(RUN).await.unwrap()["writeBack"].clone();
            assert_eq!((&record["state"], &record["busy"]), (&json!("busy"), &json!(ALL)), "{context}: {record}");
            assert!(message(&f).await.contains("“sub/a.txt、sub/b.txt、sub/c.txt”正被其他程序打开"), "{context}: {record}");
            drop(programs);
            assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0), "{context}");
            f.click("publish").await.unwrap();

            let programs = in_use();
            let said = f.undo().await.unwrap_err();
            assert!(said.contains("没有撤销，你的文件夹保持原样。“sub/a.txt、sub/b.txt、sub/c.txt”现在读不了"), "{context}: {said}");
            drop(programs);
            assert_eq!((sub(&f).as_str(), f.open_journals()), (AFTER, 0), "{context}");
            f.undo().await.unwrap();
            assert_eq!(sub(&f), BEFORE, "{context}");
            f.finished().await;
        }
    }
}

// Everybody may open it, but another program has locked what is in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_locked_inside_is_named() {
    let f = fixture("lp1-locked").await;
    let lock = || {
        let file = OpenOptions::new().read(true).share_mode(7).open(f.user.join("sub/b.txt")).unwrap();
        file.try_lock().unwrap();
        file
    };
    let program = lock();
    assert_eq!(std::fs::read(f.user.join("sub/b.txt")).unwrap_err().raw_os_error(), Some(33));
    f.click("publish").await.unwrap_err();
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!((&record["state"], &record["busy"]), (&json!("busy"), &json!(["sub/b.txt"])), "{record}");
    drop(program);
    assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0));
    f.click("publish").await.unwrap();

    let program = lock();
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("“sub/b.txt”现在读不了，或者正被其他程序打开"), "{said}");
    drop(program);
    f.undo().await.unwrap();
    assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0));
    f.finished().await;
}

// Another program looks into the new file under the name it has first, and lets nobody remove that until it is to be
// removed once more, when all is taken back. The disk says only that something is in use.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_beside_a_file_is_told_with_its_name() {
    let f = with_more("lp1-beside", "sub/0.txt").await;
    let program: Arc<Mutex<Option<File>>> = Arc::default();
    let opened = program.clone();
    f.faults(TestHooks {
        before_remove: Some(Arc::new(move |k, path| {
            let mut program = opened.lock().unwrap();
            if k == 0 && program.is_none() && path.to_string_lossy().ends_with(".tmp") {
                *program = Some(OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap());
            } else {
                program.take();
            }
        })),
        ..Default::default()
    });
    f.click("publish").await.unwrap_err();
    let said = message(&f).await;
    assert!(said.contains("处理“sub/0.txt”和它旁边的临时文件时，磁盘报错："), "{said}");
    f.faults(TestHooks::default());
    drop(program);
    assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0), "{said}");
    f.click("publish").await.unwrap();
    assert_eq!(sub(&f), format!("0=new {AFTER}"));
    f.finished().await;
}

// In the way of an undo that is going on, and still there when what it did is to be taken back: said by the undo
// itself, with what helps, and not only by the next look.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_is_held_up_in_the_middle_says_what_helps() {
    let f = fixture("lp1-undo-held").await;
    f.click("publish").await.unwrap();
    let program: Arc<Mutex<Option<File>>> = Arc::default();
    let opened = program.clone();
    f.faults(TestHooks {
        before_remove: Some(Arc::new(move |k, path| {
            let mut program = opened.lock().unwrap();
            if k == 0 && program.is_none() && path.to_string_lossy().ends_with(".tmp") {
                *program = Some(OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap());
            }
        })),
        ..Default::default()
    });
    let said = f.undo().await.unwrap_err();
    assert!(program.lock().unwrap().take().is_some(), "nothing was in the way: {said}");
    assert!(said.contains("撤销中途出了问题，没有做完") && said.contains("sub/a.txt") && said.contains(CLOSE), "{said}");
    assert_eq!(f.open_journals(), 1, "{said}");
    f.faults(TestHooks::default());
    f.undo().await.unwrap();
    assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0));
    f.finished().await;
}

// Cut off by something else, with no program in the way: none is blamed, by the undo itself either.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_cut_off_blames_no_program() {
    let f = fixture("lp1-undo-cut").await;
    f.click("publish").await.unwrap();
    f.faults(on(false, Some(CrashPoint::AfterOp(0))));
    let said = f.undo().await.unwrap_err();
    assert!(said.contains("撤销中途出了问题，没有做完，过程都记下来了。这些文件可能只撤销了一半：sub/a.txt。"), "{said}");
    assert!(!said.contains("请关掉") && !said.contains("成员写的"), "{said}");
    f.faults(TestHooks::default());
    f.undo().await.unwrap();
    assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0));
    f.finished().await;
}

// Its last program has yet to let go of a file that was deleted: until then the system says of it what it says of a
// file without rights. Nobody can tell the two apart, so both are said.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_about_to_go_is_not_said_to_be_without_rights_only() {
    const DELETE: u32 = 0x1_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    for undoing in [false, true] {
        let f = fixture("lp1-going").await;
        if undoing {
            f.click("publish").await.unwrap();
        }
        let path = f.user.join("sub/c.txt");
        let program = OpenOptions::new().read(true).share_mode(7).open(&path).unwrap();
        drop(OpenOptions::new().access_mode(DELETE).share_mode(7).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(&path).unwrap());
        let said = if undoing { f.undo().await.unwrap_err() } else { f.click("publish").await.unwrap_err().message };
        for part in ["系统不让程序读取“sub/c.txt”。多半是没有权限", "可能是别的程序正要删除它"] {
            assert!(said.contains(part), "{undoing}, not said: {part}\n{said}");
        }
        assert!(!said.contains("你没有"), "{undoing}: {said}");
        drop(program);
        f.finished().await;
    }
}

// Nobody has the file open: that is not said, and closing programs would not help.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_user_may_not_replace_is_told_as_that() {
    const RIGHTS: &str = "系统不让程序改名或删除“sub/c.txt”。多半是没有权限（错误码 ERROR_ACCESS_DENIED(5)）：请检查它和所在文件夹的权限，设了“拒绝”的要去掉；属于别的用户时，请那个用户或管理员来改。权限没问题的话，可能是别的程序正要删除它，或者被安全软件拦住了。处理好以后，再";
    const IN_USE: &str = "系统报的是：被占用，错误码 ERROR_SHARING_VIOLATION(32)。";
    for no_hard_links in [false, true] {
        for with_open in [false, true] {
            let context = format!("no links {no_hard_links}, another one open {with_open}");
            let f = fixture("lw1-right").await;
            f.faults(on(no_hard_links, None));
            let rights = NoRight::to_replace(&f.user.join("sub/c.txt"));
            let program = with_open.then(|| open(&f.user.join("sub/a.txt")));
            let refused = f.click("publish").await.unwrap_err();
            let mut said = format!("没有写回，你的文件夹保持原样。{RIGHTS}在恢复区点“写回文件夹”。");
            if with_open {
                said.push_str("“sub/a.txt”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。");
                said.push_str(IN_USE);
            }
            assert_eq!((refused.code, message(&f).await), (Some("WRITEBACK_FAILED"), said), "{context}");
            assert_eq!((sub(&f).as_str(), f.open_journals()), (BEFORE, 0), "{context}");
            drop((rights, program));
            f.click("publish").await.unwrap();

            let rights = NoRight::to_replace(&f.user.join("sub/c.txt"));
            let program = with_open.then(|| open(&f.user.join("sub/a.txt")));
            let mut said = format!("没有撤销，你的文件夹保持原样。{RIGHTS}撤销一次。");
            if with_open {
                said.push_str("“sub/a.txt”现在读不了，或者正被其他程序打开，请关掉用着它的程序，然后再撤销一次。");
                said.push_str(IN_USE);
            }
            assert_eq!(f.undo().await.unwrap_err(), said, "{context}");
            assert_eq!((sub(&f).as_str(), f.open_journals()), (AFTER, 0), "{context}");
            drop((rights, program));
            f.undo().await.unwrap();
            assert_eq!(sub(&f), BEFORE, "{context}");
            f.finished().await;
        }
    }
}
