//! A folder inside the user's folder goes away while a write-back or an undo is half done: the user is told
//! which one, and what is said to help does help, as far as is said.

use std::path::Path;

use serde_json::json;

use super::local_publish_tests::{RUN, contents};
use super::local_run_tests::Fixture;
use super::local_settle_tests::held;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::util::{TestDir, dir_link, test_dir};

const NAMED: &str = "子文件夹“sub”不在原来的位置了";
const BACK: &str = "请把它放回原来的位置";
const ANEW: &str = "新建一个同名的空文件夹，程序就能收尾，但里面的文件只补得回一部分";

/// `sub/` has a.txt and b.txt, which the member changes, c.txt, which they delete, and keep.txt; n.txt is new.
async fn fixture(label: &str) -> Fixture {
    let user = test_dir(&format!("{label}-user"));
    std::fs::create_dir(user.join("sub")).unwrap();
    for name in ["a", "b", "c", "keep"] {
        std::fs::write(user.join(format!("sub/{name}.txt")), format!("old {name}")).unwrap();
    }
    let f = Fixture::of(label, user).await;
    f.delivered(member).await;
    f
}

fn member(candidate: &Path) {
    for name in ["a", "b", "n"] {
        std::fs::write(candidate.join(format!("sub/{name}.txt")), format!("new {name}")).unwrap();
    }
    std::fs::remove_file(candidate.join("sub/c.txt")).unwrap();
}

fn on(no_hard_links: bool) -> TestHooks {
    TestHooks { no_hard_links, ..Default::default() }
}

/// What is in `sub/`, as `a=old`.
fn sub(f: &Fixture) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).split(' ').next().unwrap().to_string();
    let all = contents(&f.user).into_iter().filter(|(path, _)| path.starts_with("sub/"));
    all.map(|(path, bytes)| format!("{}={}", path[4..].trim_end_matches(".txt"), text(&bytes))).collect::<Vec<_>>().join(" ")
}

fn take(f: &Fixture) -> TestDir {
    let away = test_dir("gone-away");
    std::fs::rename(f.user.join("sub"), away.join("sub")).unwrap();
    away
}

async fn message(f: &Fixture) -> String {
    f.run(RUN).await.unwrap()["writeBack"]["message"].as_str().unwrap().to_string()
}

fn names_it(said: &str, label: &str) {
    assert!(said.contains(NAMED) && said.contains(BACK) && said.contains(ANEW), "{label}: {said}");
}

const BEFORE: &str = "a=old b=old c=old keep=old";
const AFTER: &str = "a=new b=new keep=old n=new";

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_gone_is_named_and_either_way_out_ends_it() {
    for no_hard_links in [false, true] {
        // With what a new empty folder gets back: every file that the write-back had touched. Not what it had
        // nothing to do with.
        for (point, way, anew) in [
            (CrashPoint::AfterMovedAside(0), "end", "a=old"),
            (CrashPoint::AfterMovedAside(0), "publish", "a=old"),
            (CrashPoint::BeforeFinish, "restart", "a=old b=old c=old"),
        ] {
            for new in [false, true] {
                let label = format!("no links {no_hard_links}, {point:?}, {way}, new {new}");
                let f = fixture("r4-gone").await;
                f.faults(TestHooks { crash: Some(point), ..on(no_hard_links) });
                f.click("publish").await.unwrap_err();
                f.faults(on(no_hard_links));
                let away = take(&f);
                // Whatever is tried meanwhile, it stays open and says why.
                names_it(&f.click("publish").await.unwrap_err().message, &label);
                names_it(&message(&f).await, &label);
                if way == "restart" {
                    f.restart().await;
                    f.faults(on(no_hard_links));
                    names_it(&message(&f).await, &label);
                }
                if way == "end" {
                    let refused = f.click("end").await.unwrap_err().message;
                    names_it(&refused, &label);
                    assert!(refused.contains("现在还不能结束这一轮"), "{label}: {refused}");
                }
                assert_eq!(f.open_journals(), 1, "{label}");
                if new {
                    std::fs::create_dir(f.user.join("sub")).unwrap();
                } else {
                    std::fs::rename(away.join("sub"), f.user.join("sub")).unwrap();
                }
                let done = match way {
                    "restart" => {
                        f.restart().await;
                        Ok(json!(null))
                    }
                    way => f.click(way).await,
                };
                assert_eq!(f.open_journals(), 0, "{label}");
                let said = message(&f).await;
                assert!(!said.contains(NAMED), "{label}: {said}");
                if new {
                    assert_eq!(sub(&f), anew, "{label}: {said}");
                    // Everything the member was to change and that is not back is named.
                    assert!(said.contains("除了下面点名的文件"), "{label}: {said}");
                    for file in ["sub/a.txt", "sub/b.txt"] {
                        assert!(said.contains(file), "{label}: {said}");
                    }
                    // Its turn had not come: nobody makes it anew, and its backup is named.
                    assert_eq!(said.contains("“sub/c.txt”的在“"), !anew.contains("c=old"), "{label}: {said}");
                    assert_eq!(done.is_err(), way == "publish", "{label}: written over what the user has");
                } else {
                    done.unwrap_or_else(|e| panic!("{label}: {}", e.message));
                    assert_eq!(sub(&f), if way == "end" { BEFORE } else { AFTER }, "{label}: {said}");
                }
                f.finished().await;
            }
        }
    }
}

// Gone before the write-back had moved anything: there is nothing to wait for, and where the backups are is said.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_went_before_its_turn_keeps_nothing_open() {
    for no_hard_links in [false, true] {
        let f = fixture("r5-gone-before").await;
        f.faults(TestHooks { crash: Some(CrashPoint::AfterStaged(0)), ..on(no_hard_links) });
        f.click("publish").await.unwrap_err();
        f.faults(on(no_hard_links));
        let _away = take(&f);
        f.restart().await;
        assert_eq!((f.open_journals(), sub(&f)), (0, String::new()), "{no_hard_links}");
        let said = message(&f).await;
        assert!(said.contains("这些文件写回没有动过，现在不在原来的位置：sub/a.txt、sub/b.txt、sub/c.txt。"), "{no_hard_links}: {said}");
        for file in ["sub/a.txt", "sub/b.txt", "sub/c.txt"] {
            let at = said.split(&format!("“{file}”的在“")).nth(1).and_then(|rest| rest.split('”').next()).unwrap_or_default();
            let old = format!("old {}", &file[4..5]);
            assert_eq!(std::fs::read_to_string(at).unwrap(), old, "{no_hard_links}: {said}");
        }
        f.finished().await;
    }
}

// Taken away while the write-back runs, and a link in its place: said at once, not only by the next click.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_goes_during_the_write_back_is_named_at_once() {
    for linked in [false, true] {
        let f = fixture("r4-gone-now").await;
        let (away, other) = (test_dir("r4-gone-now-away"), test_dir("r4-gone-now-other"));
        let (from, to, target) = (f.user.join("sub"), away.join("sub"), other.to_path_buf());
        let hook = move |k: usize, _: &Path| {
            if k == 1 && from.is_dir() && !to.exists() {
                std::fs::rename(&from, &to).unwrap();
                if linked {
                    dir_link(&from, &target);
                }
            }
        };
        f.faults(TestHooks { before_place: Some(std::sync::Arc::new(hook)), ..Default::default() });
        let said = f.click("publish").await.unwrap_err().message;
        names_it(&said, &format!("{linked}"));
        assert!(said.contains("这些文件跟着它不见了，还没恢复：") && !said.contains("请关掉正在用这些文件的程序"), "{linked}: {said}");
        // The name is for the words only.
        let run = f.run(RUN).await.unwrap();
        assert_eq!(run["writeBack"]["goneFolders"], json!(["sub"]));
        assert!(super::delivery::live(&run).await["writeBack"].get("goneFolders").is_none());
        f.faults(TestHooks::default());
        if linked {
            std::fs::remove_dir(f.user.join("sub")).or_else(|_| std::fs::remove_file(f.user.join("sub"))).unwrap();
        }
        std::fs::rename(away.join("sub"), f.user.join("sub")).unwrap();
        f.click("publish").await.unwrap();
        assert_eq!(sub(&f), AFTER, "{linked}");
        assert!(std::fs::read_dir(&*other).unwrap().next().is_none(), "{linked}: something was written where the link leads");
        f.finished().await;
    }
}

// A file that another program holds is nothing to look for a folder for.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_in_use_is_not_a_missing_folder() {
    let f = fixture("r4-gone-held").await;
    f.faults(TestHooks { crash: Some(CrashPoint::AfterOp(1)), ..Default::default() });
    f.click("publish").await.unwrap_err();
    f.faults(held());
    let said = f.click("publish").await.unwrap_err().message;
    assert!(!said.contains("子文件夹") && !said.contains("同名"), "{said}");
    f.faults(TestHooks::default());
    f.click("publish").await.unwrap();
    assert_eq!(sub(&f), AFTER);
    f.finished().await;
}

// While the run waits for the user, a dispatch is refused before anything looks at the journal: only the
// click and a start go on with it, and only they are named.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_goes_on_with_it_is_promised() {
    for away in [false, true] {
        let f = fixture("r4-promise").await;
        f.faults(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() });
        let mut said = f.click("publish").await.unwrap_err().message;
        f.faults(TestHooks::default());
        let elsewhere = std::path::PathBuf::from(format!("{}-away", f.user.display()));
        if away {
            std::fs::rename(&*f.user, &elsewhere).unwrap();
            said = f.click("publish").await.unwrap_err().message;
            std::fs::rename(&elsewhere, &*f.user).unwrap();
        }
        assert!(!said.contains("派工") && !said.contains("刷新"), "{away}: {said}");
        assert!(said.contains("写回文件夹") && said.contains("重启本软件"), "{away}: {said}");
        f.card("plan_b", json!({})).await;
        let refused = f.approve("plan_b").await.unwrap_err();
        assert!(refused.contains("等你决定") && f.open_journals() == 1, "{away}: {refused}");
        f.restart().await;
        assert_eq!((sub(&f).as_str(), f.open_journals()), (AFTER, 0), "{away}: {}", message(&f).await);
        f.finished().await;
    }
}

// The same for an undo: its way back is the user's own content, unless it has to give way itself.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_names_the_folder_too() {
    for (point, way, new, then) in [
        (CrashPoint::AfterMovedAside(0), "undo", true, "a=old c=old"),
        (CrashPoint::BeforeFinish, "restart", true, "a=new b=new n=new"),
        (CrashPoint::BeforeFinish, "undo", false, BEFORE),
    ] {
        let label = format!("{point:?}, {way}, new {new}");
        let f = fixture("r4-gone-undo").await;
        f.click("publish").await.unwrap();
        f.faults(TestHooks { crash: Some(point), ..Default::default() });
        f.undo().await.unwrap_err();
        f.faults(TestHooks::default());
        let away = take(&f);
        names_it(&f.undo().await.unwrap_err(), &label);
        f.restart().await;
        let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
        names_it(undo["message"].as_str().unwrap(), &label);
        assert_eq!(f.open_journals(), 1, "{label}");
        if new {
            std::fs::create_dir(f.user.join("sub")).unwrap();
        } else {
            std::fs::rename(away.join("sub"), f.user.join("sub")).unwrap();
        }
        if way == "undo" {
            f.undo().await.unwrap();
        } else {
            f.restart().await;
        }
        assert_eq!((sub(&f).as_str(), f.open_journals()), (then, 0), "{label}: {}", f.run(RUN).await.unwrap()["writeBack"]);
        f.finished().await;
    }
}
