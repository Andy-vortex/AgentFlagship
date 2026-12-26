//! The checks right before a write-back or an undo, each asked by itself: whatever another check would
//! have caught as well, this one has to stop it (`local::publish::land`, `local::undo`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::git_run::{Base, RunIntegration};
use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::{Fixture, git, task};
use super::local_settle_tests::{cut, held};
use super::{dispatch, runs};
use crate::local::publish::{self, Landing};
use crate::local::work;
use crate::local::writeback::{CrashPoint, TestHooks};

/// The candidate of the stored run, taken up again at its commit `sha`.
pub(crate) async fn candidate(run: &Value, sha: &str) -> RunIntegration {
    let text = |key: &str| run[key].as_str().unwrap().to_string();
    let base = Base {
        workspace: text("workspace"),
        repository: text("repository"),
        original_branch: text("originalBranch"),
        original_sha: text("originalSha"),
    };
    RunIntegration::reconnect(&base, &PathBuf::from(text("candidatePath")), &text("candidateBranch"), sha).await.unwrap()
}

fn waiting(landing: Landing) -> Value {
    match landing {
        Landing::Waiting(record) => record,
        landing => panic!("{landing:?}"),
    }
}

// The commit that is there now is not the one the review looked at.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_reviewed_commit_is_written() {
    let f = Fixture::new("l6-guard-reviewed").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let reviewed = run["candidateSha"].as_str().unwrap().to_string();
    let path = PathBuf::from(run["candidatePath"].as_str().unwrap());
    std::fs::write(path.join("没复核过.txt"), "x\n").unwrap();
    git(&path, &["add", "-A"]).await;
    git(&path, &["commit", "-q", "-m", "后来又提交的"]).await;
    let later = git(&path, &["rev-parse", "HEAD"]).await;
    // The candidate went on, and the run still names the reviewed commit.
    let gone_on = candidate(&run, &later).await;
    let told = waiting(publish::land(&f.state, &gone_on, &run, false, async { None }, || false).await);
    assert!(told["message"].as_str().unwrap().contains("和复核过的对不上"), "{told}");
    assert_eq!(contents(&f.user), before, "something was written");
    // The run names another commit than the candidate has.
    git(&path, &["reset", "-q", "--hard", &reviewed]).await;
    let back = candidate(&run, &reviewed).await;
    let mut other = run.clone();
    other["candidateSha"] = json!(later);
    let told = waiting(publish::land(&f.state, &back, &other, false, async { None }, || false).await);
    assert!(told["message"].as_str().unwrap().contains("和复核过的对不上"), "{told}");
    // And one that began somewhere else.
    other = run.clone();
    other["originalSha"] = json!(reviewed);
    let told = waiting(publish::land(&f.state, &back, &other, false, async { None }, || false).await);
    assert!(told["message"].as_str().unwrap().contains("和复核过的对不上"), "{told}");
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_written_once_the_copy_has_moved() {
    let f = Fixture::new("l6-guard-copy").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    git(&f.mirror, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "动过"]).await;
    let told = waiting(publish::land(&f.state, &integration, &run, false, async { None }, || false).await);
    assert!(told["message"].as_str().unwrap().contains("和派工时不一样了"), "{told}");
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    git(&f.mirror, &["reset", "-q", "--hard", run["originalSha"].as_str().unwrap()]).await;
    f.finished().await;
}

// The run is cancelled while its end waits for the project.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_cancelled_while_it_waits_for_the_project_is_not_written() {
    let f = Fixture::new("l6-guard-stopped").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    let held = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (asked, state, of) = (stop.clone(), f.state.clone(), run.clone());
    let landing = tokio::spawn(async move {
        publish::land(&state, &integration, &of, false, async { None }, || asked.load(std::sync::atomic::Ordering::SeqCst)).await
    });
    tokio::task::yield_now().await;
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    drop(held);
    let told = waiting(landing.await.unwrap());
    assert_eq!(told["state"], "stopped", "{told}");
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "written after it was cancelled");
    f.finished().await;
}

// The earlier try is not ended yet: no second one begins over it, and nobody forgets whose journal it is.
#[tokio::test(flavor = "multi_thread")]
async fn no_write_back_begins_over_an_unfinished_one() {
    let f = Fixture::new("l6-guard-open").await;
    f.delivered(three).await;
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.click("publish").await.unwrap_err();
    let (id, half) = (f.run(RUN).await.unwrap()["writeBack"]["id"].clone(), contents(&f.user));
    f.faults(held());
    let refused = f.click("publish").await.unwrap_err();
    assert!(refused.message.contains("没有做完") && refused.message.contains("别的.txt"), "{}", refused.message);
    assert_eq!((contents(&f.user), f.open_journals()), (half, 1));
    assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["id"], id, "another write-back was begun");
    f.faults(TestHooks::default());
    f.click("publish").await.unwrap();
    assert_eq!((read(f.user.join("说明.txt")), f.open_journals()), ("成员写的\r\n".into(), 0));
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_undo_begins_over_an_unfinished_one() {
    let f = Fixture::new("l6-guard-undo").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.undo().await.unwrap_err();
    let (id, half) = (f.run(RUN).await.unwrap()["writeBack"]["undo"]["id"].clone(), contents(&f.user));
    f.faults(held());
    let refused = f.undo().await.unwrap_err();
    assert!(refused.contains("停在半路"), "{refused}");
    assert_eq!((contents(&f.user), f.open_journals()), (half, 1));
    assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["undo"]["id"], id, "another undo was begun");
    f.faults(TestHooks::default());
    let told = f.undo().await.unwrap();
    assert_eq!(told["writeBack"]["undo"]["id"], id, "{told}");
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_undo_while_another_run_needs_the_copy() {
    let f = Fixture::new("l6-guard-busy").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let written = contents(&f.user);
    f.card("plan_b", json!({})).await;
    f.approve("plan_b").await.unwrap();
    let head = f.head().await;
    let refused = f.undo().await.unwrap_err();
    assert!(refused.contains("还有一轮任务没结束"), "{refused}");
    let other = f.leave("plan_b", json!({"phase": "REVIEWED", "settled": true})).await;
    let refused = f.undo().await.unwrap_err();
    assert!(refused.contains("等你决定"), "{refused}");
    assert_eq!((contents(&f.user), f.head().await), (written, head), "undone under a run that waits");
    other.close(false).await.unwrap();
    f.finished().await;
}

// A kernel that is killed in the middle must know at its next start whose journal it finds.
#[tokio::test(flavor = "multi_thread")]
async fn the_run_knows_of_a_write_back_before_a_file_is_touched() {
    let f = Fixture::new("l6-guard-first").await;
    f.delivered(three).await;
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (state, into, root) = (f.state.clone(), seen.clone(), f.mirror.parent().unwrap().join("journal"));
    f.faults(TestHooks {
        before_move_aside: Some(Arc::new(move |_, _| {
            let run = tokio::runtime::Handle::current().block_on(state.db.call(|conn| runs::get_run(conn, RUN))).unwrap().unwrap();
            let open = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().file_name().to_string_lossy().into_owned();
            into.lock().unwrap().push(json!([run["writeBack"]["state"], run["writeBack"]["id"] == json!(open)]));
        })),
        ..Default::default()
    });
    f.click("publish").await.unwrap();
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|s| *s == json!(["writing", true])), "{seen:?}");
    f.faults(TestHooks::default());
    f.finished().await;
}

// The tasks of the run are not those of the approved plan.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_other_tasks_than_its_plan_is_never_written() {
    let f = Fixture::new("l6-guard-tasks").await;
    f.delivered(three).await;
    let before = contents(&f.user);
    f.store(|run| run["tasks"][0]["executionSpec"] = json!("别的事")).await;
    assert!(!f.preview().await["actions"].as_array().unwrap().contains(&json!("publish")));
    f.click("publish").await.unwrap_err();
    assert_eq!(contents(&f.user), before);
    // Half written when that was found: taken back, never carried on.
    f.store(|run| run["tasks"][0] = task()).await;
    f.faults(cut(CrashPoint::AfterOp(1)));
    f.click("publish").await.unwrap_err();
    f.store(|run| run["tasks"][0]["executionSpec"] = json!("别的事")).await;
    f.restart().await;
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    f.finished().await;
}

// Taken up again after an interruption: written by a click of its own, not by the old approval.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_has_no_approval_of_its_own() {
    let f = Fixture::new("l6-guard-resumed").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (first, _) = f.state.orchestrator.registry().run(RUN).unwrap();
    assert_eq!(first.lock().await.evidence.get("userApproved"), Some(&json!(true)));
    f.leave("plan_a", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING"})).await;
    assert_eq!(f.run(RUN).await.unwrap()["userApproved"], true);
    f.click("resume").await.unwrap();
    let (again, _) = f.state.orchestrator.registry().run(RUN).expect("resumed");
    {
        let run = again.lock().await;
        assert_eq!(run.evidence.get("resumed"), Some(&json!(true)));
        assert_eq!(run.evidence.get("userApproved"), None, "the old approval came along");
        assert!(!run.allow_auto_publish);
    }
    f.end().await;
}

// `WRITE_BACK_READY` off: members are not started on a local folder, and nothing is written into it.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_gate_starts_and_writes_nothing() {
    const CLOSED: &str = "还不能把改动写回本地文件夹";
    let f = Fixture::new("l6-gate").await;
    f.delivered(three).await;
    let before = contents(&f.user);
    let id = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap().id;
    work::closed::add(&id);
    let refused = f.click("publish").await.unwrap_err();
    assert!(refused.message.contains(CLOSED), "{}", refused.message);
    assert_eq!((contents(&f.user), f.open_journals()), (before.clone(), 0), "written with the gate closed");
    f.card("plan_b", json!({})).await;
    let refused = f.approve("plan_b").await.unwrap_err();
    assert!(refused.contains(CLOSED), "{refused}");
    assert_eq!(f.plan("plan_b").await["status"], "PENDING");
    let options = dispatch::DispatchOptions { run_id: "run_direct".into(), ..Default::default() };
    let refused = dispatch::dispatch(&f.state, &f.session, &[task()], "改说明", options).await.unwrap_err();
    assert!(refused.to_string().contains(CLOSED), "{refused}");
    assert!(f.state.orchestrator.registry().all().is_empty(), "started with the gate closed");
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}
