//! Why a write-back or an undo did not go through, as the user is told it: a copy of the program's own that cannot be
//! read is not lost, a full disk under the program's data is not one under their files, and a program that has a file
//! open is only blamed when there is one. Each reason leads to what they can do about it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents};
use super::local_run_tests::Fixture;
use crate::local::evidence_tests::refuse_writes;
use crate::local::settle;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::{Unreadable, test_dir};

/// By their ops: the member changed the first and the third, deleted the second, and made the fourth.
const FILES: [&str; 4] = ["0.txt", "sub/a.txt", "sub/b.txt", "z.txt"];
const OURS: &str = "程序数据所在的磁盘报错：";
/// "No space left", "access denied" and a device that fails, as the system numbers them.
const FULL: i32 = if cfg!(windows) { 112 } else { 28 };
const DENIED: i32 = if cfg!(windows) { 5 } else { 13 };
const BROKEN: i32 = if cfg!(windows) { 1117 } else { 5 };
const IN_USE: i32 = if cfg!(windows) { 32 } else { 16 };
/// What the system says of a file that is [`Unreadable`].
const SHUT: i32 = if cfg!(windows) { IN_USE } else { DENIED };

/// How each of them is told: of which kind it is, and its number and name, by which its reason can be looked for.
fn told(code: i32) -> &'static str {
    match code {
        FULL if cfg!(windows) => "空间不够，错误码 ERROR_DISK_FULL(112)",
        FULL => "空间不够，错误码 ENOSPC(28)",
        DENIED if cfg!(windows) => "没有权限，错误码 ERROR_ACCESS_DENIED(5)",
        DENIED => "没有权限，错误码 EACCES(13)",
        IN_USE if cfg!(windows) => "被占用，错误码 ERROR_SHARING_VIOLATION(32)",
        IN_USE => "被占用，错误码 EBUSY(16)",
        BROKEN if cfg!(windows) => "读写出错，错误码 ERROR_IO_DEVICE(1117)",
        BROKEN => "读写出错，错误码 EIO(5)",
        other => panic!("{other}"),
    }
}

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

/// Which of [`FILES`] are as before (`o`), the member's (`n`), or something else, and how many names of ours there are.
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

/// The write-back, or the undo of one that is written: what refuses it says.
async fn refused(f: &Fixture, undoing: bool) -> String {
    if undoing { f.undo().await.unwrap_err() } else { f.click("publish").await.unwrap_err().message }
}

async fn again(f: &Fixture, undoing: bool) {
    if undoing {
        f.undo().await.unwrap();
    } else {
        f.click("publish").await.unwrap();
    }
}

async fn ready(label: &str, undoing: bool, no_hard_links: bool) -> Fixture {
    let f = fixture(label).await;
    f.faults(on(no_hard_links, None));
    if undoing {
        f.click("publish").await.unwrap();
    }
    f
}

/// All copies of the program's own, of the journal that is open, as the system writes their paths.
fn copies(f: &Fixture) -> Vec<PathBuf> {
    let (dir, _) = f.journal();
    let all = ["pre", "new"].into_iter().flat_map(|of| std::fs::read_dir(dir.join(of)).unwrap());
    all.map(|entry| entry.unwrap().path().components().collect()).collect()
}

fn says(said: &str, what: &[&str], never: &[&str], context: &str) {
    for part in what {
        assert!(said.contains(part), "{context}, not said: {part}\n{said}");
    }
    for part in never {
        assert!(!said.contains(part), "{context}, not so: {part}\n{said}");
    }
}

// Another program has the copies open. The file that the user changed meanwhile, and the one that was moved aside:
// they are told where the old content of each is, and that it cannot be read now. It is not lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_is_in_use_is_named_and_not_said_to_be_lost() {
    for undoing in [false, true] {
        for no_hard_links in [false, true] {
            // An undo that finds the file changed needs no backup any more: see the next test.
            for changed in [false, true].into_iter().filter(|changed| !(undoing && *changed)) {
                let context = format!("undoing {undoing}, no links {no_hard_links}, changed {changed}");
                let f = ready("lp1r-backup", undoing, no_hard_links).await;
                f.faults(on(no_hard_links, Some(if changed { CrashPoint::AfterOp(1) } else { CrashPoint::AfterMovedAside(0) })));
                refused(&f, undoing).await;
                f.faults(on(no_hard_links, None));
                if changed {
                    std::fs::write(f.user.join("0.txt"), "the user's").unwrap();
                }
                let (dir, journal) = f.journal();
                let op = journal.ops.iter().find(|op| op.path == "0.txt").unwrap();
                let backup: PathBuf = dir.join(op.pre.as_ref().unwrap()).components().collect();
                let shut: Vec<Unreadable> = copies(&f).iter().map(|copy| Unreadable::new(copy)).collect();
                for time in 1..=2 {
                    let said = refused(&f, undoing).await;
                    let at = backup.to_string_lossy();
                    says(
                        &said,
                        &[&at, "现在读不了", "请关掉用着它的程序", told(SHUT)],
                        &["找不到了", "坏了", "不在了：", "磁盘报错"],
                        &format!("{context} {time}"),
                    );
                }
                drop(shut);
                if changed {
                    // It gives way to the user, and says where the old one is.
                    let said = refused(&f, undoing).await;
                    says(&said, &[&backup.file_name().unwrap().to_string_lossy(), "需要时可以拷回来"], &["读不了"], &context);
                    assert_eq!(std::fs::read_to_string(f.user.join("0.txt")).unwrap(), "the user's", "{context}");
                } else {
                    again(&f, undoing).await;
                    assert_eq!(state(&f), if undoing { "oooo" } else { "nnnn" }, "{context}");
                }
                assert_eq!(f.open_journals(), 0, "{context}");
                f.finished().await;
            }
        }
    }
}

// The journal is over, and the copy of what the user wrote over could not be read at the last look: where it is, is
// said, and that nobody has seen what is in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_is_in_use_at_the_end_is_not_said_to_be_lost_either() {
    for undoing in [false, true] {
        let f = ready("lp1r-backup-end", undoing, false).await;
        f.faults(on(false, Some(CrashPoint::AfterOp(0))));
        refused(&f, undoing).await;
        f.faults(on(false, None));
        let (dir, journal) = f.journal();
        let first = &journal.ops[0];
        let (path, pre) = (f.user.join(&first.path), first.pre.clone().unwrap());
        std::fs::write(&path, "the user's").unwrap();
        // Not touched by it at all, and deleted by the user meanwhile.
        let untouched = journal.ops[2].pre.clone().unwrap();
        std::fs::remove_file(f.user.join("sub/b.txt")).unwrap();
        let shut = [&pre, &untouched].map(|copy| Unreadable::new(&dir.join(copy)));
        // The undo leaves that file out, and is done.
        let said = if undoing {
            f.undo().await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string()
        } else {
            refused(&f, undoing).await
        };
        // On Windows a folder is not moved while a file in it is open.
        let filed = dir.parent().unwrap().with_file_name("history").join(dir.file_name().unwrap());
        let now = if dir.exists() { &dir } else { &filed };
        drop(shut);
        let over = crate::local::journal::read(now).unwrap();
        assert!(!over.is_open() && over.ops.iter().all(|op| op.mark.is_none()), "{undoing}: {said} {:?}", over.ops);
        for copy in [&pre, &untouched] {
            let copy: PathBuf = now.join(copy).components().collect();
            assert!(copy.is_file(), "{}", copy.display());
            says(&said, &[&copy.to_string_lossy(), "没能核对", told(SHUT)], &["丢了", "坏了", "找不到了"], &format!("{undoing}"));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"the user's");
        assert!(!f.user.join("sub/b.txt").exists());
        f.finished().await;
    }
}

// Only the record of the program cannot be written: once or for good, at the first step or in the middle. The disk
// that is full is the one of the program's data, and no file of the user's is in the way.
#[tokio::test(flavor = "multi_thread")]
async fn a_journal_that_cannot_be_written_is_not_blamed_on_the_users_files() {
    for undoing in [false, true] {
        for code in [FULL, DENIED, IN_USE] {
            let more: &[(usize, usize)] = if code == FULL { &[(1, 1), (2, usize::MAX), (6, 1)] } else { &[] };
            for (skip, times) in [(2, 1), (6, usize::MAX)].iter().chain(more).copied() {
                let context = format!("undoing {undoing}, error {code}, from {skip} on, {times} times");
                let f = ready("lp1r-journal", undoing, false).await;
                let project = f.mirror.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
                refuse_writes(&project, skip, times, code);
                let said = refused(&f, undoing).await;
                refuse_writes(&project, 0, 0, code);
                let why = format!("{OURS}{}", told(code));
                says(&said, &[&why, "满没满"], &["处理“"], &context);
                says(&said.replace(&why, ""), &[], &["请关掉", "权限", "占用", "其他程序打开", "错误码"], &context);
                if skip < 6 && times == 1 {
                    // Nothing was done to any of them.
                    says(&said, &[], &FILES, &context);
                }
                again(&f, undoing).await;
                assert_eq!((state(&f).as_str(), f.open_journals()), (if undoing { "oooo" } else { "nnnn" }, 0), "{context}");
                f.finished().await;
            }
        }
    }
}

// The same after a stop: the next click cannot write what it is about to do.
#[tokio::test(flavor = "multi_thread")]
async fn a_journal_that_cannot_be_written_after_a_stop_is_told_as_that() {
    for undoing in [false, true] {
        for code in [FULL, DENIED, IN_USE] {
            for times in [1, usize::MAX].into_iter().filter(|times| *times == 1 || code == FULL) {
                let context = format!("undoing {undoing}, error {code}, {times} times");
                let f = ready("lp1r-journal-stop", undoing, false).await;
                f.faults(on(false, Some(CrashPoint::AfterMovedAside(2))));
                refused(&f, undoing).await;
                f.faults(on(false, None));
                let project = f.mirror.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
                refuse_writes(&project, 0, times, code);
                let said = refused(&f, undoing).await;
                refuse_writes(&project, 0, 0, code);
                let why = format!("{OURS}{}", told(code));
                says(&said, &[&why], &[], &context);
                says(&said.replace(&why, ""), &[], &["请关掉", "权限", "占用", "错误码"], &context);
                again(&f, undoing).await;
                assert_eq!((state(&f).as_str(), f.open_journals()), (if undoing { "oooo" } else { "nnnn" }, 0), "{context}");
                f.finished().await;
            }
        }
    }
}

/// Takes from the user the right to write in the file until this is dropped.
pub(crate) struct ReadOnly(PathBuf, std::fs::Permissions);

impl ReadOnly {
    pub(crate) fn new(path: PathBuf) -> ReadOnly {
        let before = std::fs::metadata(&path).unwrap().permissions();
        let mut now = before.clone();
        now.set_readonly(true);
        std::fs::set_permissions(&path, now).unwrap();
        ReadOnly(path, before)
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, self.1.clone());
    }
}

// The user made two of the files read-only and changed nothing in them. The undo stops before it does anything, says
// which ones, and is there to be clicked again: as a write-back does.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_stops_for_a_file_that_is_read_only_and_can_be_done_after_that() {
    for no_hard_links in [false, true] {
        for changed in [false, true] {
            let context = format!("no links {no_hard_links}, another one changed {changed}");
            let f = ready("lp1r-read-only", true, no_hard_links).await;
            if changed {
                std::fs::write(f.user.join("z.txt"), "the user's").unwrap();
            }
            let before = contents(&f.user);
            let read_only = ["0.txt", "sub/b.txt"].map(|rel| ReadOnly::new(f.user.join(rel)));
            let said = f.undo().await.unwrap_err();
            says(
                &said,
                &["“0.txt、sub/b.txt”", "先去掉只读", "没有撤销，你的文件夹保持原样。", "再撤销一次"],
                &["改过", "正在改"],
                &context,
            );
            assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{context}: {said}");
            let run = f.run(RUN).await.unwrap();
            assert_eq!(run["writeBack"]["undo"], Value::Null, "{context}");
            drop(read_only);
            let done = f.undo().await.unwrap();
            let kept = if changed { json!(["z.txt"]) } else { json!([]) };
            assert_eq!(done["writeBack"]["undo"]["kept"], kept, "{context}: {done}");
            assert_eq!(state(&f), if changed { "ooo?" } else { "oooo" }, "{context}");
            f.finished().await;
        }
    }
}

// What a run that is cancelled says of a write-back that stopped in the middle: a program that has a file open is told
// as that, and a disk that fails as that, both with the number of the error.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_says_what_really_stopped_it() {
    const CLOSE: &str = "请关掉正在用这些文件的程序";
    for no_hard_links in [false, true] {
        for code in [IN_USE, BROKEN] {
            let context = format!("no links {no_hard_links}, error {code}");
            let f = ready("lp1r-cancelled", false, no_hard_links).await;
            // From the third file on nothing can be done to any file any more.
            let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fail = move |k: usize, _| {
                stopped.fetch_or(k == 2, std::sync::atomic::Ordering::SeqCst);
                stopped.load(std::sync::atomic::Ordering::SeqCst).then(|| std::io::Error::from_raw_os_error(code))
            };
            f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..on(no_hard_links, None) });
            f.click("publish").await.unwrap_err();
            let record = f.run(RUN).await.unwrap()["writeBack"].clone();
            assert_eq!(record["state"], "unfinished", "{context}: {record}");
            let live = settle::cancelled(record)["message"].as_str().unwrap().to_string();
            // And by the next look, which finds the same.
            f.store(|run| run["cancelled"] = json!(true)).await;
            settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
            let later = f.run(RUN).await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string();
            for (when, said) in [("live", live), ("later", later)] {
                let context = format!("{context}, {when}");
                says(&said, &["写回停在了半路", "0.txt"], &[], &context);
                if code == IN_USE {
                    says(&said, &[CLOSE, told(code)], &["磁盘报错"], &context);
                } else {
                    says(&said, &[&format!("磁盘报错：{}", told(code))], &[CLOSE, "占用", OURS], &context);
                }
            }
            f.faults(on(no_hard_links, None));
            settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
            assert_eq!((state(&f).as_str(), f.open_journals()), ("oooo", 0), "{context}");
            f.finished().await;
        }
    }
}

// The names of the new files could not be made sure of at the end, and that is all: no program is blamed for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_synced_is_told_with_the_error() {
    let f = ready("lp1r-sync", false, true).await;
    f.faults(on(true, Some(CrashPoint::BeforeFinish)));
    f.click("publish").await.unwrap_err();
    let sync = |_: &Path| Some(std::io::Error::from_raw_os_error(BROKEN));
    f.faults(TestHooks { fail_sync_dir: Some(Arc::new(sync)), ..on(true, None) });
    let said = f.click("publish").await.unwrap_err().message;
    says(&said, &[&format!("磁盘报错：{}", told(BROKEN))], &["请关掉", "权限", "占用"], "sync");
    f.faults(on(true, None));
    f.click("publish").await.unwrap();
    assert_eq!((state(&f).as_str(), f.open_journals()), ("nnnn", 0));
    f.finished().await;
}

// The journal cannot be read, and the write-back or the undo stopped in the middle: which files it may be about is on
// record all the same, and the one that lies in the folder under a name of ours can be seen.
#[tokio::test(flavor = "multi_thread")]
async fn a_journal_that_cannot_be_read_leaves_the_files_named() {
    for undoing in [false, true] {
        for no_hard_links in [false, true] {
            let context = format!("undoing {undoing}, no links {no_hard_links}");
            let f = ready("lp1r-unread", undoing, no_hard_links).await;
            f.faults(on(no_hard_links, Some(CrashPoint::AfterMovedAside(2))));
            refused(&f, undoing).await;
            f.faults(on(no_hard_links, None));
            let (dir, journal) = f.journal();
            let aside = format!("sub/{}", journal.ops[2].old);
            assert!(f.user.join(&aside).is_file(), "{context}: nothing was moved aside");
            let shut = Unreadable::new(&dir.join("journal.json"));
            let mut all = vec![refused(&f, undoing).await];
            settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
            let record = f.run(RUN).await.unwrap()["writeBack"].clone();
            if undoing {
                all.push(record["undo"]["message"].as_str().unwrap().into());
            } else {
                all.push(record["message"].as_str().unwrap().into());
                all.push(settle::cancelled(record)["message"].as_str().unwrap().into());
            }
            for said in &all {
                says(said, &["读不出来"], &["磁盘报错"], &context);
                says(said, &FILES, &[], &context);
                says(said, &[&format!("“{aside}”"), "先别删"], &[], &context);
            }
            drop(shut);
            again(&f, undoing).await;
            assert_eq!((state(&f).as_str(), f.open_journals()), (if undoing { "oooo" } else { "nnnn" }, 0), "{context}");
            f.finished().await;
        }
    }
}

// Before an undo does anything it needs the copy of every file. Without one it says of which file, where the copy is,
// what is the matter with it, and what can be done.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_without_a_backup_says_why_and_what_to_do() {
    for (what, reason, next) in [
        ("in use", "现在读不了", "请关掉用着它的程序，然后再撤销一次"),
        ("damaged", "坏了", "请自己改回去"),
        ("gone", "不在了", "请自己改回去"),
    ] {
        let f = ready("lp1r-check", true, false).await;
        let id = f.run(RUN).await.unwrap()["writeBack"]["id"].as_str().unwrap().to_string();
        let dir = f.mirror.parent().unwrap().join("history").join(id);
        let ops = crate::local::journal::read(&dir).unwrap().ops;
        let backup: PathBuf = dir.join(ops[2].pre.as_ref().unwrap()).components().collect();
        let content = std::fs::read(&backup).unwrap();
        let shut = match what {
            "in use" => Some(Unreadable::new(&backup)),
            "damaged" => std::fs::write(&backup, "something else").map(|()| None).unwrap(),
            _ => std::fs::remove_file(&backup).map(|()| None).unwrap(),
        };
        let said = f.undo().await.unwrap_err();
        let at = format!("“{}”", backup.display());
        says(&said, &["没有撤销，你的文件夹保持原样。", "“sub/b.txt”", &at, reason, next], &["核对没有通过", "0.txt"], what);
        assert_eq!(said.contains(told(SHUT)), what == "in use", "{what}: {said}");
        assert_eq!((state(&f).as_str(), f.open_journals()), ("nnnn", 0), "{what}");
        assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["undo"], Value::Null, "{what}");
        drop(shut);
        std::fs::write(&backup, content).unwrap();
        f.undo().await.unwrap();
        assert_eq!(state(&f), "oooo", "{what}");
        f.finished().await;
    }
}

// The member had deleted the file. The undo put it back and took it away again: it is not there now, and nobody may
// read that it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_an_undo_put_back_and_took_away_again_is_not_said_to_be_there() {
    let f = ready("lp1r-not-there", true, false).await;
    let fail = |k: usize, _| (k == 2).then(|| std::io::Error::from_raw_os_error(IN_USE));
    f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..on(false, None) });
    let said = f.undo().await.unwrap_err();
    f.faults(on(false, None));
    assert!(!f.user.join("sub/a.txt").exists(), "{said}");
    says(&said, &["没有撤销。已经换回去的，又都退回到撤销之前的状态了：0.txt、sub/a.txt"], &["恢复了", "都恢复", "已经恢复"], "undo");
    f.undo().await.unwrap();
    assert_eq!(state(&f), "oooo");
    f.finished().await;
}

// Nothing was done because of one of the user's files: another program has it, or the system does not let the program
// have it, found before anything is touched or in the middle. Whoever has to find out why gets the number.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_had_is_told_with_the_number_of_the_error() {
    for undoing in [false, true] {
        for (code, late) in [(SHUT, false), (IN_USE, true), (DENIED, true)] {
            let context = format!("undoing {undoing}, error {code}, late {late}");
            let f = ready("lp1r-number", undoing, false).await;
            let before = contents(&f.user);
            let shut = if late {
                let fail = move |k: usize, _| (k == 2).then(|| std::io::Error::from_raw_os_error(code));
                f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..on(false, None) });
                None
            } else {
                Some(Unreadable::new(&f.user.join("sub/b.txt")))
            };
            let said = refused(&f, undoing).await;
            says(&said, &["sub/b.txt", told(code).split_once('，').unwrap().1], &["os error"], &context);
            if late {
                says(&said, &[told(code)], &[], &context);
            }
            drop(shut);
            f.faults(on(false, None));
            assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{context}: {said}");
            again(&f, undoing).await;
            assert_eq!(state(&f), if undoing { "oooo" } else { "nnnn" }, "{context}");
            f.finished().await;
        }
    }
}

// It stops at the third file, and from then on nothing can be done to any of them: the same click says so already.
#[tokio::test(flavor = "multi_thread")]
async fn one_that_cannot_be_taken_back_at_once_is_told_with_the_number_of_the_error() {
    for undoing in [false, true] {
        let f = ready("lp1r-live", undoing, false).await;
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fail = move |k: usize, _| {
            stopped.fetch_or(k == 2, std::sync::atomic::Ordering::SeqCst);
            stopped.load(std::sync::atomic::Ordering::SeqCst).then(|| std::io::Error::from_raw_os_error(IN_USE))
        };
        f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..on(false, None) });
        let said = refused(&f, undoing).await;
        assert_eq!(f.open_journals(), 1, "undoing {undoing}: {said}");
        says(&said, &["请关掉正在用这些文件的程序", told(IN_USE)], &["磁盘报错", "os error"], &format!("undoing {undoing}"));
        f.faults(on(false, None));
        again(&f, undoing).await;
        assert_eq!((state(&f).as_str(), f.open_journals()), (if undoing { "oooo" } else { "nnnn" }, 0), "{undoing}");
        f.finished().await;
    }
}

// The same of one that was cut off in the middle and cannot be ended: by the next click, by the one after it, and by
// a record that was stored.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_put_back_is_told_with_the_number_of_the_error() {
    for undoing in [false, true] {
        let f = ready("lp1r-stuck", undoing, false).await;
        f.faults(on(false, Some(CrashPoint::AfterMovedAside(2))));
        refused(&f, undoing).await;
        let fail = |_: usize, _| Some(std::io::Error::from_raw_os_error(IN_USE));
        f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..on(false, None) });
        for time in 1..=2 {
            let said = refused(&f, undoing).await;
            says(&said, &["请关掉正在用这些文件的程序", told(IN_USE)], &["磁盘报错", "os error"], &format!("undoing {undoing} {time}"));
        }
        let record = f.run(RUN).await.unwrap()["writeBack"].clone();
        let stored = if undoing { &record["undo"]["message"] } else { &record["message"] };
        says(stored.as_str().unwrap(), &[told(IN_USE)], &[], "stored");
        f.faults(on(false, None));
        again(&f, undoing).await;
        assert_eq!((state(&f).as_str(), f.open_journals()), (if undoing { "oooo" } else { "nnnn" }, 0), "{undoing}");
        f.finished().await;
    }
}
