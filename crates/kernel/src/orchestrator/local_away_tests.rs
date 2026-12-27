//! A folder that is no longer where it was imported from: gone, or a link stands in its place. Nothing in
//! whatever is there now is touched, the journal stays, and the user is told.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::{Fixture, files, git};
use super::local_settle_tests::cut;
use crate::local::mirror::{self, Area};
use crate::local::scan::{Native, ScanOptions};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{registry, routes};
use crate::util::{TestDir, dir_link, test_dir};

const MOVED: &str = "你的文件夹不在原来的位置了";

/// What stands in the place of the user's folder.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Now {
    /// Nothing.
    Gone,
    /// A link to another folder (a junction on Windows).
    Link,
    /// A symbolic link, where the system lets us make one.
    Symlink,
    /// The folder above it is such a link.
    LinkAbove,
}

const WAYS: [Now; 4] = [Now::Gone, Now::Link, Now::Symlink, Now::LinkAbove];

#[cfg(windows)]
fn symlink(link: &Path, target: &Path) -> bool {
    match std::os::windows::fs::symlink_dir(target, link) {
        Ok(()) => true,
        // Needs a right this account may not have; the junction above is the same case.
        Err(e) if e.raw_os_error() == Some(1314) => false,
        Err(e) => panic!("{e}"),
    }
}

#[cfg(unix)]
fn symlink(link: &Path, target: &Path) -> bool {
    dir_link(link, target);
    true
}

/// The user's folder moved away, and another one, with the same half-written files, in its place.
struct Moved {
    other: PathBuf,
    from: PathBuf,
    to: PathBuf,
    linked: bool,
    before: Vec<(PathBuf, Vec<u8>, std::time::SystemTime)>,
    _outer: TestDir,
}

fn copy(from: &Path, to: &Path) {
    for (path, bytes, _) in files(from) {
        let at = to.join(path.strip_prefix(from).unwrap());
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
}

impl Moved {
    fn new(f: &Fixture, now: Now) -> Option<Moved> {
        let outer = test_dir("l6-other");
        let other = outer.join(f.user.file_name().unwrap());
        std::fs::create_dir(&other).unwrap();
        copy(&f.user, &other);
        let from = if now == Now::LinkAbove { f.user.parent().unwrap().to_path_buf() } else { f.user.to_path_buf() };
        let to = PathBuf::from(format!("{}-moved", from.display()));
        std::fs::rename(&from, &to).unwrap();
        let linked = match now {
            Now::Gone => false,
            Now::Link => {
                dir_link(&from, &other);
                true
            }
            Now::LinkAbove => {
                dir_link(&from, &outer);
                true
            }
            Now::Symlink => {
                if !symlink(&from, &other) {
                    std::fs::rename(&to, &from).unwrap();
                    return None;
                }
                true
            }
        };
        let before = files(&other);
        Some(Moved { other, from, to, linked, before, _outer: outer })
    }

    fn check(&self, label: &str) {
        assert_eq!(files(&self.other), self.before, "{label}: another folder was changed");
        assert!(!self.other.join(".git").exists());
    }

    /// The user's folder is at its place again.
    fn back(self) {
        if self.linked {
            std::fs::remove_dir(&self.from).or_else(|_| std::fs::remove_file(&self.from)).unwrap();
        }
        std::fs::rename(&self.to, &self.from).unwrap();
    }
}

async fn nested(label: &str) -> (Fixture, TestDir) {
    let outer = test_dir(&format!("{label}-outer"));
    let above = outer.sub("上级");
    let f = Fixture::of(label, above.sub("项目")).await;
    std::mem::forget(above);
    (f, outer)
}

fn as_if_killed(run: &mut Value) {
    run["phase"] = json!("PUBLISHING");
    run["settled"] = json!(false);
    run["writeBack"]["state"] = json!("writing");
}

fn told(run: &Value) -> String {
    run["writeBack"]["message"].as_str().unwrap_or_default().to_string()
}

// The start followed the link and "restored" files of another folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_never_follows_a_link_to_another_folder() {
    for cancelled in [true, false] {
        for now in WAYS {
            let label = format!("{now:?}-{cancelled}");
            let (f, _outer) = nested(&format!("l6-away-{label}")).await;
            let before = contents(&f.user);
            f.delivered(three).await;
            f.faults(cut(CrashPoint::AfterOp(1)));
            f.click("publish").await.unwrap_err();
            f.store(|run| {
                as_if_killed(run);
                run["cancelled"] = json!(cancelled);
            })
            .await;
            let half = contents(&f.user);
            assert_ne!(half, before);
            let Some(moved) = Moved::new(&f, now) else { continue };
            f.restart().await;
            moved.check(&label);
            assert_eq!(contents(&if now == Now::LinkAbove { moved.to.join("项目") } else { moved.to.clone() }), half, "{label}");
            assert_eq!(f.open_journals(), 1, "{label}: the journal is gone");
            let run = f.run(RUN).await.unwrap();
            let said = told(&run);
            assert_eq!(run["writeBack"]["state"], "unfinished", "{label}: {run}");
            assert!(said.contains(MOVED) && said.contains("程序没有动任何文件"), "{label}: {said}");
            assert!(said.contains("别的.txt") && said.contains("新/里/页.txt"), "{label}: {said}");
            assert!(!said.contains("内容都恢复成写回之前的了") && !said.contains("保持原样"), "{label}: {said}");
            if cancelled {
                assert!(f.said(MOVED).await, "{label}: the user was not told");
            }
            moved.back();
            f.restart().await;
            assert_eq!(f.open_journals(), 0, "{label}");
            if cancelled {
                assert_eq!(contents(&f.user), before, "{label}: not taken back");
                assert!(f.said("内容都恢复成写回之前的了").await, "{label}");
            } else {
                assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n", "{label}: not carried through");
                assert_eq!(f.run(RUN).await.unwrap()["phase"], "PUBLISHED", "{label}");
            }
            f.finished().await;
        }
    }
}

// Every other way into the folder, with a write-back that is half done.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_else_touches_a_folder_in_the_place_of_the_users() {
    for now in WAYS {
        let label = format!("{now:?}");
        let (f, _outer) = nested(&format!("l6-away-any-{label}")).await;
        f.delivered(three).await;
        f.faults(cut(CrashPoint::AfterOp(1)));
        f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        let id = f.run(RUN).await.unwrap()["writeBack"]["id"].clone();
        let project = f.state.db.call(|conn| Ok(crate::local::registry::list(conn)?.remove(0))).await.unwrap();
        let Some(moved) = Moved::new(&f, now) else { continue };

        // The next plan, the click, a planning and a deletion.
        f.card("plan_b", json!({})).await;
        f.approve("plan_b").await.unwrap_err();
        assert!(f.run("run_plan_b").await.is_none(), "{label}: started in a folder nobody agreed to");
        assert!(crate::local::work::needs_card(&f.state, &f.user.to_string_lossy()).await, "{label}");
        moved.check(&label);
        let refused = f.click("publish").await.unwrap_err();
        moved.check(&label);
        assert!(refused.message.contains(MOVED) && !refused.message.contains("保持原样"), "{label}: {}", refused.message);
        assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["id"], id, "{label}: nobody knows the journal any more");
        let _ = crate::local::work::planning(&f.state, &f.user.to_string_lossy()).await;
        let deleted = routes::tests::delete_project(&f.state, &project.id, false).await.unwrap_err();
        assert!(!deleted.contains("LOCAL_PROJECT_DELETE_FAILED"), "{label}: {deleted}");
        moved.check(&label);
        assert_eq!(f.open_journals(), 1, "{label}");
        moved.back();
        f.click("publish").await.unwrap();
        assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n", "{label}");
        f.finished().await;
    }
}

// The folder may never come back: the run can be ended, and says which files may be half written.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_folder_is_away_can_be_ended_and_names_the_files() {
    for now in WAYS {
        let label = format!("{now:?}");
        let (f, _outer) = nested(&format!("l6-away-end-{label}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        f.faults(cut(CrashPoint::AfterOp(1)));
        f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        let Some(moved) = Moved::new(&f, now) else { continue };
        f.click("end").await.unwrap_or_else(|e| panic!("{label}: {}", e.message));
        moved.check(&label);
        let run = f.run(RUN).await.unwrap();
        let said = told(&run);
        assert_eq!(run["phase"], "ENDED", "{label}");
        assert!(said.contains(MOVED) && said.contains("别的.txt") && said.contains("新/里/页.txt"), "{label}: {said}");
        assert!(said.contains("下次派工、刷新文件夹、写回、撤销或重启程序时"), "{label}: {said}");
        assert_eq!(f.open_journals(), 1, "{label}");
        moved.back();
        // As it says: the next dispatch, not only a start, puts them back first.
        f.card("plan_b", json!({})).await;
        f.approve("plan_b").await.unwrap();
        assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{label}");
        assert!(f.said("内容都恢复成写回之前的了").await, "{label}");
        f.finished().await;
    }
}

// A write-back that has not begun, and the undo of one that is done.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_and_an_undo_begin_only_in_the_users_folder() {
    for now in WAYS {
        let label = format!("{now:?}");
        let (f, _outer) = nested(&format!("l6-away-begin-{label}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        let Some(moved) = Moved::new(&f, now) else { continue };
        let refused = f.click("publish").await.unwrap_err();
        assert!(refused.message.contains(MOVED), "{label}: {}", refused.message);
        moved.check(&label);
        moved.back();
        f.click("publish").await.unwrap();
        let written = contents(&f.user);
        let moved = Moved::new(&f, now).unwrap();
        let refused = f.undo().await.unwrap_err();
        assert!(refused.contains(MOVED), "{label}: {refused}");
        moved.check(&label);
        moved.back();
        assert_eq!(contents(&f.user), written, "{label}");
        f.undo().await.unwrap();
        assert_eq!(contents(&f.user), before, "{label}");
        f.finished().await;
    }
}

// An undo that was cut off, with the folder gone or replaced at the next start.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_undo_waits_for_the_folder() {
    for now in WAYS {
        let label = format!("{now:?}");
        let (f, _outer) = nested(&format!("l6-away-undo-{label}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        f.click("publish").await.unwrap();
        f.faults(cut(CrashPoint::AfterOp(0)));
        f.undo().await.unwrap_err();
        let Some(moved) = Moved::new(&f, now) else { continue };
        f.restart().await;
        moved.check(&label);
        let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
        assert_eq!(undo["state"], "writing", "{label}: {undo}");
        assert!(undo["message"].as_str().unwrap().contains(MOVED), "{label}: {undo}");
        assert_eq!(f.open_journals(), 1, "{label}");
        moved.back();
        f.restart().await;
        assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{label}");
        f.finished().await;
    }
}

// The folder the link leads to is a project too: the run is not written into that one.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_never_written_into_another_project() {
    let f = Fixture::new("l6-away-project").await;
    f.delivered(three).await;
    let moved = Moved::new(&f, Now::Link).unwrap();
    let (dir, other) = (f.data.to_path_buf(), moved.other.clone());
    let consent = registry::Consent { at: 1, text_hash: "h" };
    let project = f.state.db.call(move |conn| Ok(registry::register(conn, &dir, &other, consent).unwrap())).await.unwrap();
    // Imported for real, and with the commits of the run in its copy: but for the check, nothing is left
    // that would keep the result from being written there.
    let area = Area::new(project.mirror_path.parent().unwrap(), &moved.other).unwrap();
    mirror::import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
    let run = f.run(RUN).await.unwrap();
    let from = f.mirror.to_string_lossy().into_owned();
    git(&project.mirror_path, &["-c", "protocol.file.allow=always", "fetch", "-q", &from, run["candidateBranch"].as_str().unwrap()]).await;
    f.state.db.call(move |conn| Ok(registry::set_status(conn, &project.id, registry::Status::Ready, "")?)).await.unwrap();
    let refused = f.click("publish").await;
    moved.check("publish");
    let refused = refused.unwrap_err();
    assert!(refused.message.contains(MOVED), "{}", refused.message);
    moved.back();
    f.click("publish").await.unwrap();
    let moved = Moved::new(&f, Now::Link).unwrap();
    f.undo().await.unwrap_err();
    moved.check("undo");
    moved.back();
    f.finished().await;
}

// Not even when it is a Git project that the link leads to.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_a_git_project_does_not_make_the_folder_one() {
    let f = Fixture::new("l6-away-git").await;
    let moved = Moved::new(&f, Now::Link).unwrap();
    super::local_run_tests::git(&moved.other, &["init", "-q", "-b", "main"]).await;
    let folder = f.user.to_string_lossy().into_owned();
    assert!(crate::local::work::is_local(&f.state, &folder).await && crate::local::work::needs_card(&f.state, &folder).await);
    f.card("plan_b", json!({})).await;
    f.approve("plan_b").await.unwrap_err();
    assert!(f.run("run_plan_b").await.is_none(), "started in a folder nobody agreed to");
    moved.back();
    f.end().await;
}
