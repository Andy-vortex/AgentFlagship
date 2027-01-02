//! Another folder at the place of the user's: nothing is written into it, deleted from it or tidied up in it, whichever
//! way the program comes there, and the user has a way to say that it is theirs all the same.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rusqlite::params;
use serde_json::{Value, json};

use super::*;
use crate::local::lock;
use crate::local::routes::tests::{delete_project, told_first};
use crate::local::work::test_hooks;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::orchestrator::local_publish_tests::{RUN, contents, read, three};
use crate::orchestrator::local_run_tests::{Fixture, files};
use crate::orchestrator::recovery_ops;

const OTHER: &str = "这个位置上现在不是登记时的那个文件夹";
const UNSURE: &str = "认不出这个位置上还是不是登记时的那个文件夹";
const OTHER_THEN: &str = "这个位置上现在不是那次写回时的那个文件夹";
const BUTTON: &str = "这就是我的项目文件夹，重新认它";

type Files = Vec<(PathBuf, Vec<u8>, SystemTime)>;

fn relative(root: &Path) -> Files {
    let mut all: Files = files(root).into_iter().map(|(at, bytes, time)| (at.strip_prefix(root).unwrap().into(), bytes, time)).collect();
    all.sort();
    all
}

/// The folder of the user under another name, and another one with the very same files in its place.
struct Swapped {
    at: PathBuf,
    kept: PathBuf,
    others: Files,
    own: Files,
}

fn move_away(at: &Path) -> PathBuf {
    let kept = PathBuf::from(format!("{}-原来的", at.display()));
    fs::rename(at, &kept).unwrap();
    kept
}

impl Swapped {
    fn new(f: &Fixture) -> Swapped {
        let at = f.user.to_path_buf();
        let kept = move_away(&at);
        fs::create_dir(&at).unwrap();
        for (path, bytes, _) in files(&kept) {
            let to = at.join(path.strip_prefix(&kept).unwrap());
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, bytes).unwrap();
        }
        fs::write(at.join("别人的.txt"), "和这个项目没有关系\n").unwrap();
        Swapped { others: relative(&at), own: relative(&kept), at, kept }
    }

    /// Byte for byte, and not even written anew.
    fn untouched(&self, label: &str) {
        assert_eq!(relative(&self.at), self.others, "{label}: the other folder was changed");
        assert_eq!(relative(&self.kept), self.own, "{label}: the user's own folder was changed");
    }

    fn back(self) {
        fs::remove_dir_all(&self.at).unwrap();
        fs::rename(&self.kept, &self.at).unwrap();
    }
}

async fn row(f: &Fixture) -> LocalProject {
    f.state.db.call(|conn| Ok(registry::list(conn)?.remove(0))).await.unwrap()
}

/// The registry has this of the folder, as an older program or another disk would have left it.
async fn registered(f: &Fixture, identity: Option<&str>) {
    let identity = identity.map(str::to_string);
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE local_projects SET root_identity = ?", params![identity])?)).await.unwrap();
}

async fn write_back(f: &Fixture) -> Value {
    f.run(RUN).await.unwrap()["writeBack"].clone()
}

fn text(value: &Value) -> &str {
    value["message"].as_str().unwrap_or_default()
}

fn cut(k: usize) -> TestHooks {
    TestHooks { crash: Some(CrashPoint::AfterOp(k)), ..TestHooks::default() }
}

/// The user's yes to what they are shown now.
async fn agree(f: &Fixture) {
    let project = row(f).await;
    let (_, shown) = to_ask(&project).expect("something to ask");
    again(&f.state, &project, &shown).await.unwrap_or_else(|e| panic!("{}", e.message));
}

/// An identity of the kind that the other systems have: here nobody can tell whether it is this folder.
const FOREIGN: &str = if cfg!(windows) { "posix:1:2:3" } else { "windows:2-3" };

// ---- every way in ----

#[tokio::test(flavor = "multi_thread")]
async fn a_result_is_not_written_into_another_folder() {
    let f = Fixture::new("li1b-write").await;
    f.delivered(three).await;
    let swapped = Swapped::new(&f);
    let refused = f.click("publish").await.unwrap_err();
    swapped.untouched("the click");
    let record = write_back(&f).await;
    for said in [refused.message.as_str(), text(&record)] {
        assert!(said.contains(OTHER) && said.contains("没有写回") && said.contains(BUTTON), "{said}");
        assert!(said.contains("成果还在程序保存的那一份里") && !said.contains("已写回"), "{said}");
    }
    assert_eq!((record["state"].as_str(), f.open_journals()), (Some("failed"), 0), "{record}");
    assert_eq!(f.preview().await["writeBack"]["askFolder"], true, "{record}");
    // The result is there still, and the click that writes it.
    let run = f.run(RUN).await.unwrap();
    assert!(Path::new(run["candidatePath"].as_str().unwrap()).join("新/里/页.txt").is_file(), "{run}");
    assert!(f.preview().await["actions"].as_array().unwrap().iter().any(|a| a == "publish"));
    swapped.back();
    f.click("publish").await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    assert!(write_back(&f).await["askFolder"].is_null());
    f.finished().await;
}

// The user's answer to a conflict is about the files they were shown, and those are in the other folder.
#[tokio::test(flavor = "multi_thread")]
async fn the_members_version_does_not_replace_a_file_of_another_folder() {
    let f = Fixture::new("li1b-overwrite").await;
    f.delivered(three).await;
    fs::write(f.user.join("说明.txt"), "用户也改了\n").unwrap();
    f.click("publish").await.unwrap_err();
    assert_eq!(write_back(&f).await["state"], "conflict");
    let seen = f.seen_of("说明.txt").await;
    let swapped = Swapped::new(&f);
    let refused = f.click_overwrite(json!([{"path": "说明.txt", "choice": "useMember", "seen": seen}])).await.unwrap_err();
    swapped.untouched("the overwrite");
    assert!(refused.message.contains(OTHER), "{}", refused.message);
    swapped.back();
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_ends_nothing_in_another_folder() {
    for cancelled in [true, false] {
        let f = Fixture::new(&format!("li1b-start-{cancelled}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        f.cut_off(cut(1)).await;
        f.store(|run| {
            (run["phase"], run["settled"], run["cancelled"]) = (json!("PUBLISHING"), json!(false), json!(cancelled));
            run["writeBack"]["state"] = json!("writing");
        })
        .await;
        let swapped = Swapped::new(&f);
        f.restart().await;
        swapped.untouched("the start");
        let record = write_back(&f).await;
        let said = text(&record);
        assert_eq!((record["state"].as_str(), f.open_journals()), (Some("unfinished"), 1), "{record}");
        assert!(
            said.contains(OTHER) && said.contains("没有动这里的任何文件") && said.contains("别的.txt") && said.contains(BUTTON),
            "{said}"
        );
        assert!(!said.contains("保持原样") && !said.contains("恢复成写回之前的了"), "{said}");
        swapped.back();
        f.restart().await;
        assert_eq!(f.open_journals(), 0);
        if cancelled {
            assert_eq!(contents(&f.user), before, "not taken back");
        } else {
            assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n", "not carried through");
        }
        f.finished().await;
    }
}

// A dispatch, the click, the end of the run and the removal of the project all end what is open first.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_that_is_open_is_ended_in_another_folder_by_anything_else() {
    let f = Fixture::new("li1b-open").await;
    f.delivered(three).await;
    f.cut_off(cut(1)).await;
    f.faults(TestHooks::default());
    let id = write_back(&f).await["id"].clone();
    let swapped = Swapped::new(&f);

    f.card("plan_b", json!({})).await;
    let refused = f.approve("plan_b").await.unwrap_err();
    swapped.untouched("a dispatch");
    assert!(f.run("run_plan_b").await.is_none());

    let clicked = f.click("publish").await.unwrap_err();
    swapped.untouched("the click");
    assert_eq!(write_back(&f).await["id"], id, "nobody knows the journal any more");
    assert!(clicked.message.contains(OTHER) && !clicked.message.contains("保持原样"), "{refused} / {}", clicked.message);

    f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    swapped.untouched("the end");
    let record = write_back(&f).await;
    assert!(text(&record).contains(OTHER) && text(&record).contains("别的.txt"), "{record}");
    assert_eq!(f.open_journals(), 1);

    let project = row(&f).await;
    told_first(&f.state, &project.id).await;
    swapped.untouched("the question of a removal");
    let _ = delete_project(&f.state, &project.id).await;
    swapped.untouched("the removal");
    swapped.back();
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_undone_in_another_folder() {
    let f = Fixture::new("li1b-undo").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let swapped = Swapped::new(&f);
    let refused = f.undo().await.unwrap_err();
    swapped.untouched("the undo");
    assert!(refused.contains(OTHER_THEN) && refused.contains("没有撤销") && refused.contains("pre"), "{refused}");
    let record = write_back(&f).await;
    assert!(record["state"] == "written" && record["undo"].is_null(), "{record}");
    swapped.back();
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_cut_off_waits_for_its_folder() {
    let f = Fixture::new("li1b-undo-cut").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.faults(cut(0));
    f.undo().await.unwrap_err();
    let swapped = Swapped::new(&f);
    f.restart().await;
    swapped.untouched("the start");
    let undo = write_back(&f).await["undo"].clone();
    assert!(undo["state"] == "writing" && text(&undo).contains(OTHER) && f.open_journals() == 1, "{undo}");
    f.undo().await.unwrap_err();
    swapped.untouched("the next click");
    swapped.back();
    f.restart().await;
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

// ---- when it is asked ----

// Whoever waits for the lock waits for any time: what was true at the door says nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_swapped_during_the_wait_for_the_lock_is_told_apart() {
    for undoes in [false, true] {
        let f = Fixture::new(&format!("li1b-wait-{undoes}")).await;
        f.delivered(three).await;
        if undoes {
            f.click("publish").await.unwrap();
        }
        let id = row(&f).await.id;
        let elsewhere = lock::project(&f.data, &id).unwrap().unwrap();
        let waiting = test_hooks::on_lock_wait(&id);
        let swap = async {
            waiting.await.unwrap();
            let swapped = Swapped::new(&f);
            drop(elsewhere);
            swapped
        };
        let click = async { if undoes { f.undo().await.map(|_| ()) } else { f.click("publish").await.map(|_| ()).map_err(|e| e.message) } };
        let (came, swapped) = tokio::join!(click, swap);
        swapped.untouched("after the wait");
        let said = came.unwrap_err();
        assert!(said.contains(if undoes { OTHER_THEN } else { OTHER }), "{said}");
        swapped.back();
        f.finished().await;
    }
}

// Between two files: what is left is not done in the other folder, nor is what was done taken back there.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_swapped_between_two_files_is_told_apart() {
    let f = Fixture::new("li1b-between").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    let found = Arc::new(std::sync::Mutex::new(None));
    let (root, put) = (f.user.to_path_buf(), found.clone());
    let hook = move |k: usize, _: &Path| {
        if k == 1 && put.lock().unwrap().is_none() {
            let kept = move_away(&root);
            fs::create_dir(&root).unwrap();
            for (path, bytes, _) in files(&kept) {
                let to = root.join(path.strip_prefix(&kept).unwrap());
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::write(to, bytes).unwrap();
            }
            *put.lock().unwrap() = Some(Swapped { others: relative(&root), own: relative(&kept), at: root.clone(), kept });
        }
    };
    f.faults(TestHooks { before_op: Some(Arc::new(hook)), ..TestHooks::default() });
    let refused = f.click("publish").await.unwrap_err();
    let swapped = found.lock().unwrap().take().expect("never came to the second file");
    swapped.untouched("the second file");
    let record = write_back(&f).await;
    assert_eq!((record["state"].as_str(), f.open_journals()), (Some("unfinished"), 1), "{record}");
    assert!(!refused.message.contains("保持原样") && !text(&record).contains("已写回"), "{record}");
    swapped.back();
    // It was on its way back when the folder was gone, and that is how it ends.
    f.restart().await;
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

/// Sets when the folder was made, and tells when that was before. Nothing in it changes, nor does its path.
#[cfg(windows)]
fn set_made(dir: &Path, made: SystemTime) -> SystemTime {
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let was = fs::metadata(dir).unwrap().created().unwrap();
    let open = fs::OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir).unwrap();
    open.set_times(fs::FileTimes::new().set_created(made)).unwrap();
    was
}

// Nobody can say any more which folder it is, and nobody says that it is another one: that is no leave to go on. A
// time from before 1970 is none that an identity is made of. Only on Windows, where a program can set it.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_told_any_more_between_two_files_is_left_alone() {
    let f = Fixture::new("li1b-between-unsure").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    let found = Arc::new(std::sync::Mutex::new(None));
    let (root, put) = (f.user.to_path_buf(), found.clone());
    let hook = move |k: usize, _: &Path| {
        let mut put = put.lock().unwrap();
        if k == 1 && put.is_none() {
            let made = set_made(&root, SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(86_400));
            assert_eq!(registry::root_identity(&root), None);
            assert!(registry::in_place(&root));
            *put = Some((relative(&root), made));
        }
    };
    f.faults(TestHooks { before_op: Some(Arc::new(hook)), ..TestHooks::default() });
    let refused = f.click("publish").await.unwrap_err();
    let (left, made) = found.lock().unwrap().take().expect("never came to the second file");
    f.faults(TestHooks::default());
    assert_eq!(relative(&f.user), left, "the second file or a later one was touched, or the first one taken back");
    let record = write_back(&f).await;
    assert_eq!((record["state"].as_str(), f.open_journals()), (Some("unfinished"), 1), "{record}");
    for said in [refused.message.as_str(), text(&record)] {
        assert!(!said.contains("保持原样") && !said.contains("已写回") && !said.contains(OTHER), "{said}");
    }
    // Nor does a start end it there, and it says why.
    f.restart().await;
    assert_eq!(relative(&f.user), left, "the start");
    let record = write_back(&f).await;
    let said = text(&record);
    assert_eq!((record["state"].as_str(), f.open_journals()), (Some("unfinished"), 1), "{record}");
    assert!(said.contains(UNSURE) && said.contains("没有动这里的任何文件") && said.contains(BUTTON), "{said}");
    assert!(!said.contains("保持原样") && !said.contains("恢复成写回之前的了") && !said.contains(OTHER), "{said}");
    // It can be told again, and is the one it was.
    set_made(&f.user, made);
    f.restart().await;
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

// ---- what is known of it ----

// As it always did, and for the last time without knowing.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_registered_without_an_identity_is_written_into_and_known_from_then_on() {
    for undoes in [false, true] {
        let f = Fixture::new(&format!("li1b-old-{undoes}")).await;
        f.delivered(three).await;
        let own = registry::root_identity(&f.user).expect("the disk of the tests tells an identity");
        registered(&f, None).await;
        f.click("publish").await.unwrap();
        assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
        assert_eq!(row(&f).await.root_identity, Some(own.clone()), "not kept");
        if undoes {
            registered(&f, None).await;
            f.undo().await.unwrap();
            assert_eq!(row(&f).await.root_identity, Some(own), "not kept by the undo");
        } else {
            let place = Place::new(&f.data, &row(&f).await).unwrap();
            let swapped = Swapped::new(&f);
            assert_eq!(recognize(&f.state.db, &place, Meant::Registered).await.err(), Some(Stranger::Different));
            swapped.back();
        }
        f.finished().await;
    }
}

// Kept before the first file, so that a write-back that is cut off is ended in this folder only.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_old_project_left_open_is_ended_only_where_it_was_begun() {
    let f = Fixture::new("li1b-old-open").await;
    f.delivered(three).await;
    registered(&f, None).await;
    f.cut_off(cut(1)).await;
    f.faults(TestHooks::default());
    // As if keeping it had failed: the journal knows it all the same.
    registered(&f, None).await;
    let swapped = Swapped::new(&f);
    f.restart().await;
    swapped.untouched("the start");
    assert_eq!(f.open_journals(), 1);
    let project = row(&f).await;
    assert!(to_ask(&project).is_some(), "the user is not asked, and nothing else gets out of this: {project:?}");
    swapped.back();
    f.click("publish").await.unwrap();
    assert_eq!(f.open_journals(), 0);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_known_and_cannot_be_told_now_is_not_touched() {
    let f = Fixture::new("li1b-unsure").await;
    f.delivered(three).await;
    registered(&f, Some(FOREIGN)).await;
    let before = relative(&f.user);
    let refused = f.click("publish").await.unwrap_err();
    assert_eq!(relative(&f.user), before);
    assert!(
        refused.message.contains(UNSURE) && refused.message.contains("没有写回") && refused.message.contains(BUTTON),
        "{}",
        refused.message
    );
    assert_eq!(row(&f).await.root_identity.as_deref(), Some(FOREIGN), "taken for known");
    agree(&f).await;
    f.click("publish").await.unwrap();
    f.finished().await;
}

// ---- the way out ----

#[tokio::test(flavor = "multi_thread")]
async fn the_user_can_say_that_the_folder_is_theirs_if_they_were_shown_it() {
    let f = Fixture::new("li1b-again").await;
    f.delivered(three).await;
    let first = row(&f).await;
    assert!(to_ask(&first).is_none(), "nothing to ask about the folder itself");
    let swapped = Swapped::new(&f);
    let (why, shown) = to_ask(&first).unwrap();
    assert_eq!(why, Stranger::Different);
    let told = crate::local::away::look_at(&first).await.json();
    assert_eq!((told["state"].as_str(), told["shown"].as_str()), (Some("otherFolder"), Some(shown.as_str())), "{told}");

    for (sent, code) in [("", "SHOWN_MISSING"), ("0123", "SHOWN_CHANGED")] {
        assert_eq!(again(&f.state, &first, sent).await.unwrap_err().code, Some(code));
    }
    // Another one again since the user looked.
    let seen = swapped.at.with_extension("看过的");
    fs::rename(&swapped.at, &seen).unwrap();
    fs::create_dir(&swapped.at).unwrap();
    assert_eq!(again(&f.state, &first, &shown).await.unwrap_err().code, Some("SHOWN_CHANGED"));
    fs::remove_dir(&swapped.at).unwrap();
    assert_eq!(again(&f.state, &first, &shown).await.unwrap_err().code, Some("SHOWN_CHANGED"), "nothing is there");
    fs::rename(&seen, &swapped.at).unwrap();
    assert_eq!(row(&f).await.root_identity, first.root_identity, "kept without a yes");
    f.click("publish").await.unwrap_err();
    swapped.untouched("before the yes");

    again(&f.state, &first, &shown).await.unwrap();
    assert!(to_ask(&row(&f).await).is_none());
    assert_eq!(again(&f.state, &first, &shown).await.unwrap_err().code, Some("SHOWN_CHANGED"), "used twice");
    f.click("publish").await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    assert_eq!(relative(&swapped.kept), swapped.own, "the folder from before");
    // What was written here can be taken back here.
    f.undo().await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "第一版\r\n");
    fs::remove_dir_all(&swapped.kept).unwrap();
    f.finished().await;
}

// A disk put back from a backup must not leave a write-back open for ever.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_open_is_ended_in_the_folder_the_user_says_is_theirs() {
    let f = Fixture::new("li1b-again-open").await;
    f.delivered(three).await;
    f.cut_off(cut(1)).await;
    let swapped = Swapped::new(&f);
    f.restart().await;
    swapped.untouched("before the yes");
    agree(&f).await;
    f.click("publish").await.unwrap();
    assert_eq!((read(f.user.join("说明.txt")), f.open_journals()), ("成员写的\r\n".into(), 0));
    assert_eq!(read(f.user.join("别人的.txt")), "和这个项目没有关系\n");
    assert_eq!(relative(&swapped.kept), swapped.own, "the folder from before");
    fs::remove_dir_all(&swapped.kept).unwrap();
    f.finished().await;
}

// The user said so, and its disk tells nothing: what an open journal knows of the folder from before must not ask again.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_open_is_ended_also_where_the_disk_tells_nothing() {
    let f = Fixture::new("li1b-untold").await;
    f.delivered(three).await;
    f.cut_off(cut(1)).await;
    f.faults(TestHooks::default());
    let dir = Place::new(&f.data, &row(&f).await).unwrap().journal().join(write_back(&f).await["id"].as_str().unwrap());
    let mut journal = journal::read(&dir).unwrap();
    journal.root_identity = Some(FOREIGN.into());
    journal::write(&dir, &journal).unwrap();
    registered(&f, Some(UNTOLD)).await;
    assert!(to_ask(&row(&f).await).is_none());
    f.click("publish").await.unwrap();
    assert_eq!((read(f.user.join("说明.txt")), f.open_journals()), ("成员写的\r\n".into(), 0));
    assert_eq!(row(&f).await.root_identity, registry::root_identity(&f.user), "known from now on");
    f.finished().await;
}

// An undo belongs to the folder that was written into, whatever the user said of the project since.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_goes_by_the_folder_that_was_written_into() {
    let f = Fixture::new("li1b-undo-then").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let swapped = Swapped::new(&f);
    agree(&f).await;
    let refused = f.undo().await.unwrap_err();
    swapped.untouched("the undo after the yes");
    assert!(refused.contains(OTHER_THEN) && !refused.contains(BUTTON), "that button does not help here: {refused}");
    // The project is the other folder by now, and the one that was written into is at its place again.
    swapped.back();
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_of_a_write_back_from_before_goes_by_the_registered_folder() {
    let f = Fixture::new("li1b-undo-old").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let id = write_back(&f).await["id"].as_str().unwrap().to_string();
    let dir = Place::new(&f.data, &row(&f).await).unwrap().dir_of(&id);
    let mut journal = journal::read(&dir).unwrap();
    assert_eq!(journal.root_identity, registry::root_identity(&f.user), "the folder is not in the journal");
    journal.root_identity = None;
    journal::write(&dir, &journal).unwrap();
    assert!(!fs::read_to_string(dir.join("journal.json")).unwrap().contains("rootIdentity"));
    let swapped = Swapped::new(&f);
    let refused = f.undo().await.unwrap_err();
    swapped.untouched("the undo");
    assert!(refused.contains(OTHER) && refused.contains(BUTTON), "{refused}");
    agree(&f).await;
    f.undo().await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "第一版\r\n");
    assert_eq!(relative(&swapped.kept), swapped.own);
    fs::remove_dir_all(&swapped.kept).unwrap();
    f.finished().await;
}

// The run is over, and only the copy or the record is brought up to date: that touches no folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_reconciliation_changes_nothing_in_another_folder() {
    let f = Fixture::new("li1b-reconcile").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.undo().await.unwrap();
    let swapped = Swapped::new(&f);
    recovery_ops::reconcile(&f.state).await;
    f.restart().await;
    swapped.untouched("the reconciliation");
    swapped.back();
    f.finished().await;
}

// Half a write-back is in the user's folder, and that folder was moved away with another in its place. The question
// before a removal must not say that the folder is where it was and will be put right: it is not, and with the copy
// goes the only backup. The removal itself is not blocked once the user confirms.
#[tokio::test(flavor = "multi_thread")]
async fn removal_of_a_swapped_folder_does_not_promise_to_put_right_what_it_leaves_half_written() {
    let f = Fixture::new("li1b3-removal-swapped").await;
    f.delivered(three).await;
    f.cut_off(cut(2)).await;
    f.faults(TestHooks::default());
    f.store(|run| {
        (run["phase"], run["settled"], run["cancelled"]) = (json!("PUBLISHING"), json!(false), json!(true));
        run["writeBack"]["state"] = json!("writing");
    })
    .await;
    let swapped = Swapped::new(&f);
    let project = row(&f).await;
    let check = told_first(&f.state, &project.id).await;
    let about = check["about"].to_string();
    let found = check["found"].as_array().expect("found array");
    assert_eq!(check["folder"]["state"], "otherFolder", "{check}");
    assert!(!about.contains("程序会先收拾它") && !about.contains("还在原来的位置"), "promised to put it right: {about}");
    assert!(
        about.contains(OTHER)
            && about.contains("不会去收拾")
            && about.contains("原来那个文件夹里写到一半的文件会停在半路")
            && about.contains("移除会把这份备份一起删掉")
            && about.contains("journal"),
        "{about}"
    );
    assert!(found.iter().any(|one| one["kind"] == "halfway"), "must require explicit confirmation: {found:?}");
    let copy = f.mirror.parent().unwrap().to_path_buf();
    delete_project(&f.state, &project.id).await.unwrap();
    assert!(!copy.exists());
    swapped.untouched("after removal");
    swapped.back();
    f.finished().await;
}

// Same when the folder at the place cannot be recognized (`Unknown`): never promises to put it right.
#[tokio::test(flavor = "multi_thread")]
async fn removal_of_an_unrecognized_folder_does_not_promise_to_put_right() {
    let f = Fixture::new("li1b3-removal-unsure").await;
    f.delivered(three).await;
    f.cut_off(cut(2)).await;
    f.faults(TestHooks::default());
    f.store(|run| {
        (run["phase"], run["settled"], run["cancelled"]) = (json!("PUBLISHING"), json!(false), json!(true));
        run["writeBack"]["state"] = json!("writing");
    })
    .await;
    registered(&f, Some(FOREIGN)).await;
    let before = relative(&f.user);
    let project = row(&f).await;
    let check = told_first(&f.state, &project.id).await;
    let about = check["about"].to_string();
    let found = check["found"].as_array().expect("found array");
    assert_eq!(check["folder"]["state"], "unsureFolder", "{check}");
    assert!(!about.contains("程序会先收拾它") && !about.contains("还在原来的位置"), "promised to put it right: {about}");
    assert!(
        about.contains(UNSURE)
            && about.contains("不会去收拾")
            && about.contains("原来那个文件夹里写到一半的文件会停在半路")
            && about.contains("移除会把这份备份一起删掉")
            && about.contains("journal"),
        "{about}"
    );
    assert!(found.iter().any(|one| one["kind"] == "halfway"), "must require explicit confirmation: {found:?}");
    let copy = f.mirror.parent().unwrap().to_path_buf();
    delete_project(&f.state, &project.id).await.unwrap();
    assert!(!copy.exists());
    assert_eq!(relative(&f.user), before);
    f.finished().await;
}

// Swapped during the wait between busy retries: each retry checks the folder identity again, so the other folder is
// never touched.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_swapped_during_busy_retry_is_not_touched() {
    let busy = if cfg!(windows) { 32 } else { 16 };
    for k in [0usize, 2] {
        let f = Fixture::new(&format!("li1b3-retry-{k}")).await;
        f.delivered(three).await;
        let root = f.user.to_path_buf();
        let swapped = Arc::new(std::sync::Mutex::new(None));
        let (at, put) = (root.clone(), swapped.clone());
        let fail = move |op: usize, attempt: u32| {
            if op == k && attempt == 0 {
                let mut put = put.lock().unwrap();
                if put.is_none() {
                    let kept = move_away(&at);
                    fs::create_dir(&at).unwrap();
                    for (path, bytes, _) in files(&kept) {
                        let to = at.join(path.strip_prefix(&kept).unwrap());
                        fs::create_dir_all(to.parent().unwrap()).unwrap();
                        fs::write(to, bytes).unwrap();
                    }
                    fs::write(at.join("别人的.txt"), "和这个项目没有关系\n").unwrap();
                    *put = Some(Swapped { others: relative(&at), own: relative(&kept), at: at.clone(), kept });
                    return Some(std::io::Error::from_raw_os_error(busy));
                }
            }
            None
        };
        f.faults(TestHooks { fail_attempt: Some(Arc::new(fail)), ..TestHooks::default() });
        let came = f.click("publish").await;
        f.faults(TestHooks::default());
        assert!(came.is_err(), "k={k}: must not succeed after swap");
        let swapped = swapped.lock().unwrap().take().expect("never hit busy retry");
        swapped.untouched(&format!("busy retry k={k}"));
        swapped.back();
        f.finished().await;
    }
}

// After recognizing another folder, settling a cancelled half-written write-back states plainly that the old folder
// will not be settled, names where its backup is, and scopes "restored" to the current folder.
#[tokio::test(flavor = "multi_thread")]
async fn recognizing_another_folder_tells_that_the_old_one_is_not_settled() {
    let f = Fixture::new("li1b3-recog-msg").await;
    f.delivered(three).await;
    f.cut_off(cut(2)).await;
    f.faults(TestHooks::default());
    f.store(|run| {
        (run["phase"], run["settled"], run["cancelled"]) = (json!("PUBLISHING"), json!(false), json!(true));
        run["writeBack"]["state"] = json!("writing");
    })
    .await;
    let swapped = Swapped::new(&f);
    agree(&f).await;
    f.restart().await;
    let record = write_back(&f).await;
    let said = text(&record);
    assert!(
        said.contains("现在这个文件夹里已经写进去的，内容都恢复成写回之前的了")
            && said.contains("原来那个文件夹里写到一半的文件不会再被收拾")
            && said.contains("pre"),
        "{said}"
    );
    assert!(crate::local::publish::shown(&record)["fileNotes"].is_null(), "internal field must not leak: {record}");
    assert_eq!(relative(&swapped.kept), swapped.own, "old folder must stay untouched");
    fs::remove_dir_all(&swapped.kept).unwrap();
    f.finished().await;
}

// ---- nobody goes round it ----

/// Every source file but the tests, without its comments.
fn sources() -> Vec<(String, String)> {
    let all = crate::local::routes::tests::sources().into_iter().filter(|(rel, _)| !rel.ends_with("tests.rs") && !rel.contains("/tests/"));
    all.map(|(rel, text)| {
        let code: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
        (rel, code.join("\n"))
    })
    .collect()
}

/// Where `what` stands, and how often.
fn standing(all: &[(String, String)], what: &str) -> Vec<(String, usize)> {
    let mut found: Vec<(String, usize)> = all.iter().map(|(rel, text)| (rel.clone(), text.matches(what).count())).collect();
    found.retain(|(_, times)| *times > 0);
    found.sort();
    found
}

fn expect(all: &[(String, String)], what: &str, known: &[(&str, usize)]) {
    let known: Vec<(String, usize)> = known.iter().map(|(rel, times)| (rel.to_string(), *times)).collect();
    assert_eq!(standing(all, what), known, "{what}: a new one has to be argued for here");
}

#[test]
fn only_the_one_entry_says_which_folder_may_be_written_into() {
    let all = sources();
    // Made in `recognize`, and for tests. The fields are private, so nobody else can.
    expect(&all, "Recognized {", &[("local/recognize.rs", 5)]);
    expect(&all, "Recognized::unasked()", &[("local/publish.rs", 1), ("local/writeback/mod.rs", 1), ("local/writeback/recover.rs", 1)]);
    for (rel, text) in &all {
        for (at, _) in text.match_indices("Recognized::unasked()") {
            let before = text[..at].rfind("#[cfg(test)]").map(|from| &text[from..at]);
            assert!(before.is_some_and(|code| code.matches("fn ").count() == 1), "{rel}: not only in tests");
        }
    }
    // Asked for by those who hold the lock, right before what they do with it.
    expect(&all, "recognize(&state.db, ", &[("local/publish.rs", 2), ("local/purge/run.rs", 1), ("local/undo.rs", 2)]);
    expect(&all, "recognize(db, ", &[("local/settle.rs", 1)]);
    // What changes the folder takes it: a write-back and an undo, what is left open, and the empty folders after both.
    expect(&all, ".apply_in(known, ", &[("local/publish.rs", 1), ("local/undo.rs", 1)]);
    expect(&all, ".apply_in(", &[("local/publish.rs", 1), ("local/undo.rs", 1), ("local/writeback/mod.rs", 1)]);
    expect(&all, ".recover_each_unless(known, ", &[("local/publish.rs", 1)]);
    expect(&all, ".recover_each_unless(", &[("local/publish.rs", 1), ("local/writeback/recover.rs", 1)]);
    let writer = &all.iter().find(|(rel, _)| rel == "local/writeback/mod.rs").unwrap().1;
    for (what, times) in [("self.run(", 2), ("self.run(journal_root, req, Some(known))", 1), ("self.run(journal_root, req, None)", 1)] {
        assert_eq!(writer.matches(what).count(), times, "{what}");
    }
    let recover = &all.iter().find(|(rel, _)| rel == "local/writeback/recover.rs").unwrap().1;
    assert_eq!(recover.matches("self.recover_one(known, ").count(), 1);
    assert_eq!(recover.matches("self.recover_one(").count(), 1);
}

/// The files under `local` that change anything on a disk. Of these only `writeback` is about the user's folder, and
/// `writeback/tests/touch_only.rs` counts every call in it; the others are about the folder of the program's own data.
#[test]
fn nothing_else_under_local_changes_files_of_the_user() {
    const CHANGES: [&str; 11] = [
        "fs::write(",
        "fs::rename(",
        "fs::remove_",
        "fs::create_dir",
        "fs::copy(",
        "fs::hard_link(",
        "fs::set_permissions(",
        "File::create",
        "OpenOptions",
        "rename_no_replace(",
        "fsutil::",
    ];
    let all = sources();
    let mut found: Vec<&str> = all
        .iter()
        .filter(|(rel, text)| rel.starts_with("local/") && CHANGES.iter().any(|what| text.contains(what)))
        .map(|(rel, _)| rel.as_str())
        .collect();
    found.sort_unstable();
    assert_eq!(found, KNOWN);
}

const KNOWN: [&str; 19] = [
    "local/cleanup.rs",
    // Only in its tests.
    "local/drift.rs",
    "local/files.rs",
    // Opens a folder to learn what the system allows, and writes nothing.
    "local/held.rs",
    "local/journal.rs",
    "local/killed_locks.rs",
    "local/lock.rs",
    "local/lost.rs",
    "local/mirror.rs",
    "local/notes.rs",
    "local/publish.rs",
    // Writes only under `<data>/` (`purge.json`, temporary verify worktree); never touches the user's folder.
    "local/purge/recover.rs",
    // Writes only under `<data>/` (`purge.json`, `<data>/local-saved/...` export); never touches the user's folder.
    "local/purge/run.rs",
    "local/removal.rs",
    "local/writeback/exec.rs",
    "local/writeback/guard.rs",
    "local/writeback/helpers.rs",
    "local/writeback/mod.rs",
    "local/writeback/place.rs",
];

// The user's own click and nothing else: a scheduled task, a run nobody watches and a member have no way to it.
#[test]
fn only_the_users_click_says_that_another_folder_is_theirs() {
    let all = sources();
    expect(&all, "recognize::again(", &[("local/routes.rs", 1)]);
    expect(&all, "replace_identity(", &[("local/recognize.rs", 1), ("local/registry.rs", 1)]);
    expect(&all, "keep_identity(", &[("local/recognize.rs", 1), ("local/registry.rs", 1)]);
    // One for the route and one for the function.
    expect(&all, "recognize_again", &[("local/routes.rs", 2)]);
    expect(&all, "SET root_identity = ?", &[("local/registry.rs", 2)]);
    // One route, and its name in the list of what the contract has, word for word. No other file has it.
    expect(&all, "/recognize\"", &[("local/routes.rs", 1), ("server.rs", 1)]);
    let server = &all.iter().find(|(rel, _)| rel == "server.rs").unwrap().1;
    let list = server.split_once("pub const CONTRACT_OPERATIONS: &[&str] = &[").unwrap().1.split_once("];").unwrap().0;
    let named = list.lines().filter(|line| line.trim() == "\"POST /api/local-projects/{id}/recognize\",").count();
    assert_eq!(named, 1, "what server.rs has is not the line of the list");
    for (rel, text) in all.iter().filter(|(rel, _)| !rel.starts_with("local/")) {
        for word in ["recognize::again", "recognize_again"] {
            assert!(!text.contains(word), "{rel} has {word}");
        }
    }
}
