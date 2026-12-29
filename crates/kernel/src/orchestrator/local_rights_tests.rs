//! What the user is told when the system does not let the program make files in a folder of theirs, or a copy of the
//! program's own cannot be read: which file, why, and what helps. The others are seen to all the same, and it goes on
//! as soon as nothing is in the way.

use std::path::{Path, PathBuf};

use super::local_publish_tests::{RUN, contents};
use super::local_run_tests::Fixture;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::{NoRight, Unreadable, test_dir};

const CLOSED: &str = if cfg!(windows) {
    "系统不让程序在子文件夹“sub”里新建文件。多半是没有权限（错误码 ERROR_ACCESS_DENIED(5)）：请检查这个位置的权限，设了“拒绝”的要去掉；属于别的用户时，请那个用户或管理员来改。权限没问题的话，可能是被安全软件拦住了。"
} else {
    "系统不让程序在子文件夹“sub”里新建文件。多半是没有权限（错误码 EACCES(13)）：请检查这个位置的权限，设了“拒绝”的要去掉；属于别的用户时，请那个用户或管理员来改。权限没问题的话，可能是被安全软件拦住了。"
};
/// By their ops: the member changed the first and the third, deleted the second, and made the fourth.
const FILES: [&str; 4] = ["0.txt", "sub/a.txt", "sub/b.txt", "z.txt"];

async fn fixture(label: &str) -> Fixture {
    let user = test_dir(&format!("{label}-user"));
    std::fs::create_dir(user.join("sub")).unwrap();
    for rel in &FILES[..3] {
        std::fs::write(user.join(rel), format!("old {rel}")).unwrap();
    }
    let f = Fixture::of(label, user).await;
    f.delivered(|candidate: &Path| {
        for rel in ["0.txt", "sub/b.txt", "z.txt"] {
            std::fs::write(candidate.join(rel), format!("new {rel}")).unwrap();
        }
        std::fs::remove_file(candidate.join("sub/a.txt")).unwrap();
    })
    .await;
    f
}

/// Which of [`FILES`] are as before (`o`), the member's (`n`), or something else.
fn state(f: &Fixture) -> String {
    let now = |rel: &str| std::fs::read_to_string(f.user.join(rel)).ok();
    let each = FILES.map(|rel| {
        let old = (rel != "z.txt").then(|| format!("old {rel}"));
        let new = (rel != "sub/a.txt").then(|| format!("new {rel}"));
        if now(rel) == old {
            'o'
        } else if now(rel) == new {
            'n'
        } else {
            '?'
        }
    });
    let temps = contents(&f.user).iter().filter(|(rel, _)| rel.contains(".agentoffice-")).count();
    format!("{}{}", each.iter().collect::<String>(), "+".repeat(temps))
}

fn on(no_hard_links: bool, crash: Option<CrashPoint>) -> TestHooks {
    TestHooks { no_hard_links, crash, ..Default::default() }
}

async fn told(f: &Fixture) -> String {
    f.run(RUN).await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string()
}

// Before anything is written: the folder is named, and the user can do something about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_takes_no_new_files_is_named() {
    for no_hard_links in [false, true] {
        let f = fixture("lp1-closed").await;
        f.faults(on(no_hard_links, None));
        let closed = NoRight::to_add(&f.user.join("sub"));
        f.click("publish").await.unwrap_err();
        assert_eq!(told(&f).await, format!("没有写回，你的文件夹保持原样。{CLOSED}请在恢复区点“写回文件夹”再试。"), "{no_hard_links}");
        assert_eq!((state(&f).as_str(), f.open_journals()), ("oooo", 0), "{no_hard_links}");
        drop(closed);
        f.click("publish").await.unwrap();

        let closed = NoRight::to_add(&f.user.join("sub"));
        assert_eq!(f.undo().await.unwrap_err(), format!("{CLOSED}没有撤销，你的文件夹保持原样。请再撤销一次。"), "{no_hard_links}");
        assert_eq!((state(&f).as_str(), f.open_journals()), ("nnnn", 0), "{no_hard_links}");
        drop(closed);
        f.undo().await.unwrap();
        assert_eq!(state(&f), "oooo", "{no_hard_links}");
        f.finished().await;
    }
}

// All is written but the end, and the user does not want it. The folder keeps two of the files, and no other one: those
// are back at once. It is told again at the next click, and after a start.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_takes_no_new_files_keeps_no_other_file_from_being_taken_back() {
    for no_hard_links in [false, true] {
        let f = fixture("lp1-closed-back").await;
        f.faults(on(no_hard_links, Some(CrashPoint::BeforeFinish)));
        f.click("publish").await.unwrap_err();
        f.faults(on(no_hard_links, None));
        let closed = NoRight::to_add(&f.user.join("sub"));
        for time in 1..=2 {
            let said = f.click("end").await.unwrap_err().message;
            assert_eq!((state(&f).as_str(), f.open_journals()), ("onno", 1), "{no_hard_links} {time}: {said}");
            for part in ["sub/a.txt", "sub/b.txt", CLOSED, "这次写回要动的其他文件，内容都和写回之前一样。"] {
                assert!(said.contains(part), "{no_hard_links} {time}, not said: {part}\n{said}");
            }
            for part in ["都恢复成", "0.txt、", "z.txt", "请关掉正在用这些文件的程序", "找不到了"] {
                assert!(!said.contains(part), "{no_hard_links} {time}, not so: {part}\n{said}");
            }
        }
        f.restart().await;
        assert_eq!((state(&f).as_str(), f.open_journals()), ("onno", 1), "{no_hard_links}");
        assert!(told(&f).await.contains(CLOSED), "{no_hard_links}: {}", told(&f).await);
        drop(closed);
        f.click("end").await.unwrap();
        assert_eq!((state(&f).as_str(), f.open_journals()), ("oooo", 0), "{no_hard_links}");
        f.finished().await;
    }
}

// The same with the backup of any one of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_cannot_be_read_keeps_no_other_file_from_being_taken_back() {
    for no_hard_links in [false, true] {
        for (k, after) in [(0, "nooo"), (1, "onoo"), (2, "oono")] {
            let context = format!("no links {no_hard_links}, the backup of {}", FILES[k]);
            let f = fixture("lp1-backup").await;
            f.faults(on(no_hard_links, Some(CrashPoint::BeforeFinish)));
            f.click("publish").await.unwrap_err();
            f.faults(on(no_hard_links, None));
            let (dir, journal) = f.journal();
            assert_eq!(journal.ops.iter().map(|op| op.path.as_str()).collect::<Vec<_>>(), FILES);
            // As the system writes it.
            let backup: PathBuf = dir.join(journal.ops[k].pre.as_ref().unwrap()).components().collect();
            let shut = Unreadable::new(&backup);
            for time in 1..=2 {
                let said = f.click("end").await.unwrap_err().message;
                assert_eq!((state(&f).as_str(), f.open_journals()), (after, 1), "{context} {time}: {said}");
                let why = format!("收拾“{}”要用程序自己存的那一份，它在“{}”，现在读不了", FILES[k], backup.display());
                for part in [why.as_str(), "这次写回要动的其他文件，内容都和写回之前一样。"] {
                    assert!(said.contains(part), "{context} {time}, not said: {part}\n{said}");
                }
                for part in ["都恢复成", "找不到了", "坏了"] {
                    assert!(!said.contains(part), "{context} {time}, not so: {part}\n{said}");
                }
            }
            f.restart().await;
            assert_eq!((state(&f).as_str(), f.open_journals()), (after, 1), "{context}");
            drop(shut);
            f.click("end").await.unwrap();
            assert_eq!((state(&f).as_str(), f.open_journals()), ("oooo", 0), "{context}");
            f.finished().await;
        }
    }
}
