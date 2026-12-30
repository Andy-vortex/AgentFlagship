//! A deletion that is stopped, by the user or by the end of the kernel, that cannot be undone, or whose copy nobody can
//! tell to be the one the user saw. In none of them anything goes that may be nowhere else.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::cleanup::moment::{self, Stage};
use super::cleanup::{self, Name};
use super::registry::{self, Status};
use super::removal::{self, Job, Outcome, Why};
use super::removal_tests::{LIST, One, put, text, tree};
use super::routes::tests::code;
use super::watch::{self, Watch};
use super::{lock, notes, settle, strays, tidy, work};
use crate::orchestrator::local_run_tests::git as g;
use crate::orchestrator::orphans;
use crate::util::{NoRight, TestDir, dir_link, now_ms, test_dir};

/// Against a test that would never end.
const HUNG: Duration = Duration::from_secs(60);

fn going(one: &One) -> PathBuf {
    one.w.data.join("local").join(format!("{}.deleting", one.id))
}

async fn both(label: &str) -> [One; 2] {
    [One::new(label).await, One::left_over(&format!("{label}-left")).await]
}

fn is_leftover(one: &One) -> bool {
    one.url.starts_with(LIST)
}

/// The same project or copy, asked for under the name it has now.
fn renamed(one: &One) -> String {
    if is_leftover(one) { format!("{LIST}/{}.deleting", one.id) } else { one.url.clone() }
}

async fn ask(one: &One, url: &str, seen: &str) -> (u16, Value) {
    one.w.send("DELETE", &format!("{url}?seen={seen}"), Value::Null).await
}

/// A member's folder, with something in it that is nowhere else, and its place in the temporary folder.
async fn member(one: &One) -> (TestDir, PathBuf) {
    let temp = test_dir("deletion-member");
    let at = temp.join("agentoffice-run-0001").join("checkout");
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    g(&one.mirror(), &["worktree", "add", "--quiet", "-b", "agentoffice/run-x", &at.to_string_lossy()]).await;
    put(&at, "成员没提交的.txt", "只在这里");
    (temp, at.join("成员没提交的.txt"))
}

/// What a start and the work after it that nobody asks for do about members' folders and copies, in its order.
async fn start_again(one: &One, temp: &Path) -> Vec<PathBuf> {
    let state = &one.w.state;
    let named = state.db.call(|conn| orphans::referenced(conn)).await.map_err(|e| e.message).unwrap();
    settle::recover_all(&state.data_dir, &state.db).await.unwrap();
    let mut told: Vec<PathBuf> =
        orphans::unaccounted(temp, orphans::owner_of(&state.data_dir), &named).unwrap().into_iter().map(|one| one.path).collect();
    cleanup::sweep(&state.data_dir, &state.db, now_ms()).await.unwrap();
    if let Some(project) = one.project().await {
        let renamed = going(one).exists() && notes::read(&state.data_dir).unwrap().moved.contains(&one.id);
        let _ = tidy::tidy(state, &project, 1_000_000).await;
        // A run that is wrapped up, and one that is planned by the clock.
        let ending = work::lock_for(state, &project.mirror_path).await;
        assert_eq!(ending.is_err(), renamed);
        drop(ending);
        let planned = work::hold(state, &one.user.to_string_lossy()).await;
        if renamed && project.status == Status::Ready {
            assert!(planned.err().unwrap().contains(&format!("{}.deleting", one.id)));
        }
    }
    told.sort();
    told
}

/// Everything in the folder of all copies but the notes about them.
fn copies(one: &One) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all = tree(&one.w.data.join("local"));
    all.retain(|(path, _)| path != Path::new("leftovers.json"));
    all
}

fn half_way(dir: &Path) -> io::Result<()> {
    fs::remove_dir_all(dir.join("mirror"))?;
    Err(io::ErrorKind::PermissionDenied.into())
}

// Wherever a deletion was stopped: starts leave every file and every name as they were, and only the user goes on.
#[tokio::test]
async fn killed_at_any_step_no_start_takes_or_renames_anything() {
    let steps = [Stage::Marked, Stage::Asked, Stage::Renamed, Stage::Looked, Stage::Told, Stage::Noted];
    for step in steps.map(Some).into_iter().chain([None]) {
        for one in both("killed").await {
            let (temp, _) = member(&one).await;
            // The folder of a member of an ordinary project whose drive is away.
            let away = temp.join("gone/.git/worktrees/checkout");
            put(&temp, "agentoffice-run-0002/checkout/.git", &format!("gitdir: {}\n", away.display()));
            put(&temp, "agentoffice-run-0002/checkout/成果.txt", "只在这里");
            let trap = test_dir("deletion-trap");
            put(&trap, "用户的.txt", "x");
            dir_link(&one.mirror().join("链接"), &trap);
            let outside = (tree(&temp), tree(&trap));
            let check = one.told().await;
            assert!(text(&check, "workTree").contains("程序自己不会删它"), "{check}");
            let state = one.w.state.clone();
            let (id, seen) = (one.id.clone(), check["digest"].as_str().unwrap().to_string());
            let project = one.project().await;
            assert_eq!(project.is_none(), is_leftover(&one));
            let (told, stopped) = tokio::sync::oneshot::channel();
            if let Some(step) = step {
                moment::at(&one.w.data, step, move || told.send(()).is_ok());
            }
            let first = seen.clone();
            let work = tokio::spawn(async move {
                let (name, watch) = (Name::of(&id).unwrap(), Watch::alone());
                let remove = if step.is_none() { half_way } else { cleanup::delete };
                let job =
                    Job { data_dir: &state.data_dir, db: &state.db, name: &name, project: project.as_ref(), now: 1, watch: &watch, remove };
                // As the route tells it by the project.
                let begins = async || {
                    let (id, detail) = (id.clone(), format!(r#"{{"code":"{}","message":"x"}}"#, removal::FAILED));
                    let told = state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Failed, &detail)?)).await;
                    told.map(|_| ()).map_err(|e| Why::new("x", e.message))
                };
                job.carry_out(&seen, begins).await
            });
            if step.is_some() {
                tokio::time::timeout(HUNG, stopped).await.unwrap_or_else(|_| panic!("{step:?} was not reached")).unwrap();
                work.abort();
                assert!(work.await.is_err());
            } else {
                assert!(matches!(work.await.unwrap(), Outcome::Half(_)));
            }
            let is_half = matches!(step, Some(Stage::Noted) | None);
            let (left, row) = (copies(&one), one.project().await);
            assert_eq!(going(&one).exists(), step != Some(Stage::Marked), "{step:?}");

            for start in 0..2 {
                let told = start_again(&one, &temp).await;
                assert!(copies(&one) == left, "{step:?}, start {start}: a copy is not what it was");
                assert!((tree(&temp), tree(&trap)) == outside, "{step:?}, start {start}: a member's folder is not what it was");
                assert_eq!(one.project().await, row, "{step:?}, start {start}");
                let mut lost = vec![temp.join("agentoffice-run-0001"), temp.join("agentoffice-run-0002")];
                lost.drain(..usize::from(step == Some(Stage::Marked)));
                assert_eq!(told, lost, "{step:?}, start {start}: not told");
            }
            let listed = one.w.send("GET", LIST, Value::Null).await.1["copies"].clone();
            if is_leftover(&one) {
                let state = if is_half {
                    "half"
                } else if step == Some(Stage::Marked) {
                    "checked"
                } else {
                    "renamed"
                };
                assert_eq!((listed.as_array().unwrap().len(), listed[0]["state"].as_str()), (1, Some(state)), "{step:?}: {listed}");
            } else {
                assert_eq!(listed, json!([]), "{step:?}");
            }

            // The yes from before is over, and what is there now goes by a new one only.
            let url = if step == Some(Stage::Marked) { one.url.clone() } else { renamed(&one) };
            for seen in ["", first.as_str()].iter().take(1 + usize::from(is_half)) {
                let asked = ask(&one, &url, seen).await;
                assert_eq!(code(&asked), (409, "LOCAL_PROJECT_UNMERGED"), "{step:?}: {asked:?}");
                assert_eq!(asked.1["check"]["about"].to_string().contains("没删完就停下了"), is_half, "{step:?}: {asked:?}");
                assert!(!is_half || copies(&one) == left, "{step:?}: went on without a yes");
            }
            let check = ask(&one, &url, "").await.1["check"].clone();
            assert_eq!(ask(&one, &url, check["digest"].as_str().unwrap()).await, (200, json!({ "ok": true })), "{step:?}");
            assert!(copies(&one).is_empty() && one.project().await.is_none(), "{step:?}");
            assert!((tree(&temp), tree(&trap)) == outside, "{step:?}: more went than the copy");
        }
    }
}

/// Lets the deletion of `one` find something new at the last look, and not get its name back.
async fn leave_renamed(one: &One) -> (u16, Value) {
    let check = one.told().await;
    let late = going(one).join("mirror/刚写好的.txt");
    moment::at(&one.w.data, Stage::Renamed, move || {
        fs::write(&late, "用户刚写的").unwrap();
        false
    });
    moment::keep_the_name(&one.w.data);
    one.agree(&check).await
}

// M2
#[tokio::test]
async fn a_copy_that_does_not_get_its_name_back_is_shown_and_can_still_be_deleted() {
    for one in both("renamed").await {
        let place = going(&one).to_string_lossy().into_owned();
        let refused = leave_renamed(&one).await;
        let said = refused.1["error"].as_str().unwrap_or_default().to_string();
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
        assert!(said.contains(&format!("没删成，文件夹现在叫 {}.deleting，在 {place}", one.id)), "{said}");
        assert!(going(&one).join("mirror/刚写好的.txt").exists() && !one.copy.exists());
        let (_, seen) = one.w.send("GET", LIST, Value::Null).await;
        if is_leftover(&one) {
            let row = &seen["copies"][0];
            assert_eq!((row["name"].as_str().unwrap(), row["state"].as_str()), (format!("{}.deleting", one.id).as_str(), Some("renamed")));
            assert_eq!(row["path"].as_str().unwrap(), place);
            assert!(row["why"].as_str().unwrap().contains(&place) && row["files"].as_u64() == Some(2), "{row}");
        } else {
            // It is the copy of a project, and goes with that one only.
            assert_eq!(seen["copies"], json!([]));
            let there = ask(&one, &format!("{LIST}/{}.deleting", one.id), "x").await;
            assert_eq!(code(&there), (409, "LOCAL_PROJECT_IN_USE"), "{there:?}");
            assert_eq!(one.w.send("GET", &one.url, Value::Null).await.1["project"]["status"], "READY");
        }
        // Still under that name: what is told is of all of it, and a yes to that deletes it.
        let again = ask(&one, &renamed(&one), "").await;
        assert_eq!(code(&again), (409, "LOCAL_PROJECT_UNMERGED"), "{again:?}");
        assert_eq!(again.1["check"]["path"].as_str().unwrap(), place);
        assert!(text(&again.1["check"], "files").contains("刚写好的.txt"));
        let seen = again.1["check"]["digest"].as_str().unwrap();
        assert_eq!(ask(&one, &renamed(&one), seen).await, (200, json!({ "ok": true })));
        assert!(!going(&one).exists() && !one.copy.exists());
        assert_eq!(fs::read_to_string(one.user.join("说明.txt")).unwrap(), "第一版");
        moment::give_it_back(&one.w.data);
    }
}

// M2: read again, the project would get a second copy, and the first one would be in the way for good.
#[tokio::test]
async fn a_project_is_not_read_again_next_to_a_copy_that_has_another_name() {
    let mut one = One::new("renamed-refresh").await;
    put(&one.copy, "replaced/wb-1/说明.txt", "用户自己的版本");
    leave_renamed(&one).await;
    let refresh = format!("{}/refresh", one.url);
    let refused = one.w.send("POST", &refresh, Value::Null).await;
    assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
    assert!(refused.1["error"].as_str().unwrap().contains(".deleting"), "{refused:?}");
    assert!(!one.copy.exists() && going(&one).exists());
    let folder = one.user.to_string_lossy().into_owned();
    assert!(work::planning(&one.w.state, &folder).await.is_err());
    assert!(!one.copy.exists());

    moment::give_it_back(&one.w.data);
    while one.w.events.try_recv().is_ok() {}
    assert_eq!(one.w.send("POST", &refresh, Value::Null).await.0, 202);
    let id = one.id.clone();
    one.w.until(&id, |p| p["progress"].is_null()).await;
    assert!(!going(&one).exists() && one.copy.join("replaced/wb-1/说明.txt").exists());
    let check = one.told().await;
    assert_eq!(one.agree(&check).await.0, 200);
    assert!(!one.copy.exists());
}

// M2: as an older version left it, the copy is there twice. Each can be deleted, and neither is taken for the other.
#[tokio::test]
async fn two_copies_of_one_name_are_two() {
    let one = One::new("twice").await;
    put(&going(&one), "mirror/草稿.txt", "x");
    notes::change(&one.w.data, |notes| notes.moved.insert(one.id.clone())).unwrap();
    let check = one.told().await;
    let refused = one.agree(&check).await;
    assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"));
    assert!(refused.1["error"].as_str().unwrap().contains(&format!("{}.deleting", one.id)), "{refused:?}");
    let (_, seen) = one.w.send("GET", LIST, Value::Null).await;
    assert_eq!((seen["copies"].as_array().unwrap().len(), seen["copies"][0]["state"].as_str()), (1, Some("renamed")), "{seen}");
    let other = format!("{LIST}/{}.deleting", one.id);
    let told = ask(&one, &other, "").await;
    assert_eq!(ask(&one, &other, told.1["check"]["digest"].as_str().unwrap()).await.0, 200);
    assert!(one.mirror().join("说明.txt").exists() && !going(&one).exists());
    assert_eq!(one.agree(&one.told().await).await.0, 200);
}

fn copy_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let to = to.join(path.file_name().unwrap());
        if path.is_dir() { copy_all(&path, &to) } else { fs::copy(&path, to).map(|_| ()).unwrap() }
    }
}

// M3
#[tokio::test]
async fn the_yes_to_one_copy_is_none_to_another_with_the_same_files() {
    let one = One::left_over("digest").await;
    let other = "ffffffffffff";
    let twin = one.w.data.join("local").join(other);
    copy_all(&one.copy, &twin);
    let mine = one.told().await;
    let url = format!("{LIST}/{other}");
    let refused = ask(&one, &url, mine["digest"].as_str().unwrap()).await;
    assert!(twin.join("mirror/说明.txt").exists(), "the first request deleted it: {refused:?}");
    assert_eq!((code(&refused), &refused.1["check"]["changed"]), ((409, "LOCAL_PROJECT_UNMERGED"), &json!(true)));
    let theirs = refused.1["check"].clone();
    assert_eq!(theirs["found"], mine["found"]);
    assert_eq!(theirs["files"], mine["files"]);
    assert_ne!(theirs["digest"], mine["digest"]);
    // The same copy in another place is another one as well.
    let name = Name::of(&one.id).unwrap();
    let elsewhere = test_dir("deletion-digest-elsewhere");
    copy_all(&one.copy, &elsewhere.join("local").join(&one.id));
    let look = async |data: &Path| {
        super::check::look(&one.w.state.db, super::check::Place::of(data, &name), None, &Watch::alone()).await.unwrap().digest().to_string()
    };
    assert_eq!(look(&one.w.data).await, mine["digest"].as_str().unwrap());
    assert_ne!(look(&elsewhere).await, mine["digest"].as_str().unwrap());
    assert_eq!(ask(&one, &url, theirs["digest"].as_str().unwrap()).await.0, 200);
    assert!(one.mirror().join("说明.txt").exists());
}

fn break_git(one: &One) {
    fs::write(one.mirror().join(".git/HEAD"), "nonsense").unwrap();
}

fn readable_again(held: NoRight, path: &Path) {
    drop(held);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(fs::read_dir(path).is_ok());
}

// M4
#[tokio::test]
async fn what_cannot_be_compared_is_not_deleted() {
    for (label, folder) in [("folder", "mirror/封住的"), ("beside", "replaced/封住的"), ("git", "mirror/.git/封住的")] {
        for one in both(&format!("blocked-{label}")).await {
            break_git(&one);
            let shut = one.copy.join(folder);
            put(&shut, "a.txt", "x");
            put(&one.mirror(), "草稿.txt", "第一稿");
            // What was told while all of it could be read.
            let check = one.told().await;
            let held = NoRight::new(&shut);
            put(&one.mirror(), "草稿.txt", "第二稿");
            let digest = check["digest"].as_str().unwrap();
            for seen in ["", "x", digest] {
                let refused = ask(&one, &one.url, seen).await;
                assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{label}: {refused:?}");
                let said = refused.1["error"].as_str().unwrap();
                assert!(said.contains("没能核对这一份里的每个文件") && said.contains(&*shut.to_string_lossy()), "{label}: {said}");
                assert!(!refused.1["details"].as_str().unwrap().is_empty());
                assert_eq!(fs::read_to_string(one.mirror().join("草稿.txt")).unwrap(), "第二稿");
            }
            readable_again(held, &shut);
            // Without an answer of git alone it can be deleted: every file is looked at, and one that changed is noticed.
            assert_eq!(one.agree(&check).await.1["check"]["changed"], json!(true));
            let check = one.told().await;
            text(&check, "unknown");
            assert_eq!(one.agree(&check).await.0, 200, "{label}");
        }
    }
}

// M4: it became unreadable after the user agreed.
#[tokio::test]
async fn what_cannot_be_compared_at_the_last_look_is_not_deleted_either() {
    for one in both("blocked-late").await {
        put(&one.mirror(), "封住的/a.txt", "x");
        let check = one.told().await;
        let (shut, back) = (going(&one).join("mirror/封住的"), one.mirror().join("封住的"));
        let held = std::sync::Arc::new(std::sync::Mutex::new(None));
        let keep = held.clone();
        moment::at(&one.w.data, Stage::Renamed, move || {
            *keep.lock().unwrap() = Some(NoRight::new(&shut));
            false
        });
        let refused = one.agree(&check).await;
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
        assert!(refused.1["error"].as_str().unwrap().contains("没能核对"), "{refused:?}");
        assert!(back.exists() && !going(&one).exists());
        let mut held = held.lock().unwrap().take().unwrap();
        held.moved_to(&back);
        readable_again(held, &back);
        assert_eq!(one.agree(&one.told().await).await.0, 200);
    }
}

// M4: whether the user still has a file is one of the things that are compared.
#[tokio::test]
async fn without_an_answer_of_the_users_folder_nothing_is_deleted() {
    let one = One::new("blocked-folder").await;
    let check = one.told().await;
    let sub = one.user.join("sub");
    fs::rename(&sub, one.user.join("away")).unwrap();
    dir_link(&sub, &sub);
    for seen in ["", check["digest"].as_str().unwrap()] {
        let refused = ask(&one, &one.url, seen).await;
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
        let said = refused.1["error"].as_str().unwrap();
        assert!(said.contains("你自己的文件夹里是不是还有这些文件") && said.contains(&*sub.to_string_lossy()), "{said}");
        assert!(one.mirror().join("sub/b.txt").exists());
    }
}

// M4: the records of this program are one of the things that are compared.
#[tokio::test]
async fn without_an_answer_of_the_database_nothing_is_deleted() {
    let one = One::left_over("blocked-records").await;
    let check = one.told().await;
    one.sql("ALTER TABLE messages RENAME TO away").await;
    let refused = one.agree(&check).await;
    assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"));
    assert!(refused.1["error"].as_str().unwrap().contains("没能核对程序里还有没有记录提到它"), "{refused:?}");
    assert!(one.mirror().join("说明.txt").exists());
    one.sql("ALTER TABLE away RENAME TO messages").await;
    assert_eq!(one.agree(&check).await.0, 200);
}

/// The steps told so far of the copy `id`.
fn steps(one: &mut One) -> Vec<Value> {
    let mut told = Vec::new();
    while let Ok(event) = one.w.events.try_recv() {
        if event["type"] == "LOCAL_COPY_PROGRESS" {
            assert_eq!(event["id"].as_str(), Some(one.id.as_str()));
            told.push(event);
        }
    }
    told
}

// How far it is, for whoever waits.
#[tokio::test]
async fn both_the_look_and_the_deletion_are_told() {
    for mut one in both("progress").await {
        let check = one.told().await;
        let told = steps(&mut one);
        assert_eq!(told[0], json!({ "type": "LOCAL_COPY_PROGRESS", "id": one.id, "step": "looking", "files": 0, "total": null }));
        assert!(told.iter().all(|one| one["step"] == "looking"), "{told:?}");
        assert_eq!(one.agree(&check).await.0, 200);
        let told = steps(&mut one);
        assert_eq!(told[0]["step"], "looking");
        // Looked through once more, and now it is known how much there is.
        assert!(told.iter().any(|one| one["step"] == "looking" && one["total"].as_u64() > Some(2)), "{told:?}");
        let last = told.last().unwrap();
        assert!(last["step"] == "deleting" && last["total"].as_u64() > Some(2), "{told:?}");
        assert!(!watch::is_open(&one.w.data, &one.id));
    }
}

#[tokio::test]
async fn a_look_can_be_stopped_and_nothing_was_done() {
    // The first look; the first one after the yes; and with the copy under its other name.
    for (label, when, passed) in
        [("first", Stage::Asked, 0), ("second", Stage::Asked, 1), ("last", Stage::Renamed, 1), ("done", Stage::Looked, 1)]
    {
        for one in both(&format!("stop-{label}")).await {
            let seen = if passed == 0 { String::new() } else { one.told().await["digest"].as_str().unwrap().to_string() };
            let before = tree(&one.copy);
            let (told, reached) = tokio::sync::oneshot::channel();
            let (data, id) = (one.w.data.to_path_buf(), one.id.clone());
            // Looking takes for ever, or the stop comes in the very last moment.
            let for_ever = move || told.send(()).is_ok();
            match when {
                Stage::Asked => moment::at(&one.w.data, Stage::Asked, for_ever),
                Stage::Renamed => moment::at(&one.w.data, Stage::Renamed, move || {
                    moment::at(&data, Stage::Asked, for_ever);
                    false
                }),
                _ => moment::at(&one.w.data, Stage::Looked, move || {
                    watch::cancel(&data, &id);
                    let _ = for_ever();
                    false
                }),
            }
            let stop = async {
                tokio::time::timeout(HUNG, reached).await.unwrap().unwrap();
                if when != Stage::Looked {
                    let stopped = one.w.send("POST", &format!("/api/local-projects/{}/cancel", one.id), Value::Null).await;
                    assert_eq!((stopped.0, stopped.1["project"].is_null()), (200, is_leftover(&one)), "{stopped:?}");
                }
            };
            let answered = async { tokio::join!(ask(&one, &one.url, &seen), stop) };
            let (answer, ()) = tokio::time::timeout(HUNG, answered).await.unwrap();
            assert_eq!(code(&answer), (409, "LOCAL_PROJECT_CANCELLED"), "{label}: {answer:?}");
            assert!(tree(&one.copy) == before && !going(&one).exists(), "{label}");
            assert!(notes::read(&one.w.data).unwrap().moved.is_empty());
            if !is_leftover(&one) {
                assert_eq!(one.w.send("GET", &one.url, Value::Null).await.1["project"]["status"], "READY");
            }
            let check = one.told().await;
            assert_eq!(one.agree(&check).await.0, 200, "{label}");
        }
    }
}

#[tokio::test]
async fn a_deletion_that_has_begun_is_not_stopped() {
    for one in both("stop-late").await {
        let check = one.told().await;
        let (data, id) = (one.w.data.to_path_buf(), one.id.clone());
        moment::at(&one.w.data, Stage::Told, move || {
            watch::cancel(&data, &id);
            false
        });
        assert_eq!(one.agree(&check).await.0, 200);
        assert!(!one.copy.exists() && !going(&one).exists());
    }
    // Nothing is looked at: for a project that is no error, and there is no such copy without one.
    let one = One::new("stop-nothing").await;
    let cancel = async |id: &str| one.w.send("POST", &format!("/api/local-projects/{id}/cancel"), Value::Null).await;
    assert_eq!((cancel(&one.id).await.0, cancel("ffffffffffff").await.0), (200, 404));
}

// Two windows: the second one does not get into the first one's way.
#[tokio::test]
async fn one_deletion_of_a_copy_at_a_time() {
    for one in both("two-windows").await {
        let check = one.told().await;
        let (told, reached) = tokio::sync::oneshot::channel();
        moment::at(&one.w.data, Stage::Looked, move || told.send(()).is_ok());
        let _first = one.agree(&check);
        tokio::pin!(_first);
        tokio::select! {
            answer = &mut _first => panic!("{answer:?}"),
            reached = tokio::time::timeout(HUNG, reached) => reached.unwrap().unwrap(),
        }
        let busy = if is_leftover(&one) { "LOCAL_PROJECT_IN_USE" } else { "LOCAL_PROJECT_BUSY" };
        assert_eq!(code(&one.ask("").await), (409, busy));
        // And while it is looked through for the last time, it is not shown as left over.
        assert_eq!(one.w.send("GET", LIST, Value::Null).await.1["copies"], json!([]));
        assert!(going(&one).exists());
    }
}

// The digest is of all that tells one state from the next, one thing at a time.
#[tokio::test]
async fn each_thing_that_changes_takes_the_yes_back() {
    let same_size = |path: &Path, text: &str| {
        let at = fs::metadata(path).unwrap().modified().unwrap() + Duration::from_secs(2);
        fs::write(path, text).unwrap();
        fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
    };
    for (what, broken) in [
        ("a file next to git's own", true),
        ("only the time of one of them", true),
        ("a recorded file is gone", false),
        ("in a repository inside", false),
        ("only the content of a kept version", false),
    ] {
        for one in both("each").await {
            put(&one.mirror(), ".git/notes.txt", "aaaa");
            put(&one.mirror(), "inner/.git/config", "aaaa");
            put(&one.copy, "replaced/wb-1/说明.txt", "aaaa");
            if broken {
                break_git(&one);
            }
            let check = one.told().await;
            match what {
                "a file next to git's own" => put(&one.mirror(), ".git/more.txt", "x"),
                "only the time of one of them" => same_size(&one.mirror().join(".git/notes.txt"), "bbbb"),
                "a recorded file is gone" => fs::remove_file(one.mirror().join("sub/b.txt")).unwrap(),
                "in a repository inside" => put(&one.mirror(), "inner/.git/config", "aaaabbbb"),
                _ => {
                    let path = one.copy.join("replaced/wb-1/说明.txt");
                    let at = fs::metadata(&path).unwrap().modified().unwrap();
                    fs::write(&path, "bbbb").unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
                }
            }
            let refused = one.agree(&check).await;
            assert_eq!(code(&refused), (409, "LOCAL_PROJECT_UNMERGED"), "{what}: {refused:?}");
            assert!(one.mirror().join("说明.txt").exists());
        }
    }
}

// A link in the place of a member's folder: nobody looked at what they had there, and nobody says that there was nothing.
#[tokio::test]
async fn a_member_folder_that_is_a_link_is_not_called_empty() {
    let one = One::new("member-link").await;
    let (temp, file) = member(&one).await;
    let checkout = file.parent().unwrap();
    fs::rename(checkout, temp.join("moved")).unwrap();
    dir_link(checkout, &temp.join("moved"));
    let check = one.told().await;
    let tree = check["found"].as_array().unwrap().iter().find(|found| found["kind"] == "workTree").unwrap();
    assert!(tree["text"].as_str().unwrap().contains("只能当作有"), "{tree}");
}

#[test]
fn a_link_is_one_thing_and_not_what_it_leads_to() {
    let (root, outside) = (test_dir("deletion-links"), test_dir("deletion-links-outside"));
    put(&outside, "用户的.txt", "x");
    put(&root, "a.txt", "a");
    dir_link(&root.join("link"), &outside);
    let all = strays::all(&root, None, |_| true);
    assert_eq!(all.files.iter().map(|one| one.name.as_str()).collect::<Vec<_>>(), ["a.txt", "link"]);
    assert_eq!((all.unsure.len(), all.bytes, strays::count(&root)), (0, 1, 2));
}

// A second yes that does not fit moves nothing, and does not even begin to.
#[tokio::test]
async fn a_yes_to_something_else_does_not_touch_the_copy() {
    for one in both("no-begin").await {
        let begun = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let note = begun.clone();
        moment::at(&one.w.data, Stage::Marked, move || {
            note.store(true, std::sync::atomic::Ordering::SeqCst);
            false
        });
        assert_eq!(code(&ask(&one, &one.url, "x").await), (409, "LOCAL_PROJECT_UNMERGED"));
        assert!(!begun.load(std::sync::atomic::Ordering::SeqCst));
    }
}

// It said that it is being deleted, and then it could not be written down: the project is what it was.
#[tokio::test]
async fn a_project_that_was_not_deleted_does_not_say_that_it_was_begun() {
    let one = One::new("status").await;
    let check = one.told().await;
    let data = one.w.data.to_path_buf();
    let state = std::sync::Arc::new(std::sync::Mutex::new(None));
    let keep = state.clone();
    moment::at(&one.w.data, Stage::Told, move || {
        let before_notes = notes::read(&data).unwrap();
        let guard = notes::write_refusal::refuse(&data);
        *keep.lock().unwrap() = Some((before_notes, guard));
        false
    });
    let refused = one.agree(&check).await;
    assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
    let project = one.w.send("GET", &one.url, Value::Null).await.1["project"].clone();
    assert_eq!((&project["status"], &project["problem"]), (&json!("READY"), &Value::Null));
    assert!(one.mirror().join("说明.txt").exists());
    let (before_notes, _guard) = state.lock().unwrap().take().unwrap();
    assert_eq!(notes::read(&one.w.data).unwrap(), before_notes);
    assert!(!notes::has_temp_files(&one.w.data));
}

// The rest of an older deletion is still written down, and there is a new and complete copy.
#[tokio::test]
async fn an_older_yes_is_none_to_a_copy_that_came_since() {
    let one = One::new("since").await;
    let old = notes::Cleared { id: one.id.clone(), path: "x".into(), bytes: None, why: "x".into(), at: 1, project: true, done: false };
    notes::change(&one.w.data, |notes| notes.begin(old)).unwrap();
    put(&going(&one), "rest.txt", "x");
    let before = tree(&one.copy);
    let check = one.told().await;
    // The rest is in the way, is shown, and goes by a click of its own.
    let refused = one.agree(&check).await;
    assert!(code(&refused) == (409, "LOCAL_PROJECT_IN_USE") && refused.1["error"].as_str().unwrap().contains(".deleting"), "{refused:?}");
    assert!(tree(&one.copy) == before && going(&one).exists());
    let (_, seen) = one.w.send("GET", LIST, Value::Null).await;
    assert_eq!((seen["copies"].as_array().unwrap().len(), seen["copies"][0]["state"].as_str()), (1, Some("half")), "{seen}");
    let rest = format!("{LIST}/{}.deleting", one.id);
    let told = ask(&one, &rest, "").await;
    assert_eq!(ask(&one, &rest, told.1["check"]["digest"].as_str().unwrap()).await.0, 200);
    assert!(tree(&one.copy) == before && !going(&one).exists());
    assert_eq!(one.agree(&one.told().await).await.0, 200);
}

// Another kernel on the same data folder may be deleting it right now.
#[tokio::test]
async fn half_a_copy_that_somebody_has_is_not_called_stopped() {
    let one = One::left_over("held").await;
    let old = notes::Cleared { id: one.id.clone(), path: "x".into(), bytes: None, why: "x".into(), at: 1, project: false, done: false };
    fs::rename(&one.copy, going(&one)).unwrap();
    notes::change(&one.w.data, |notes| notes.begin(old)).unwrap();
    let state = &one.w.state;
    let held = lock::project(&state.data_dir, &one.id).unwrap().unwrap();
    let fates = cleanup::sweep(&state.data_dir, &state.db, now_ms()).await.unwrap();
    assert!(matches!(fates.values().next(), Some(cleanup::Fate::Held(_))), "{fates:?}");
    drop(held);
    let fates = cleanup::sweep(&state.data_dir, &state.db, now_ms()).await.unwrap();
    assert_eq!(fates.values().next(), Some(&cleanup::Fate::Stopped));
    assert!(going(&one).join("mirror/说明.txt").exists());
}
