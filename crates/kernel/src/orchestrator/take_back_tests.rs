//! An approval is used up only by a run that has begun: whatever happens to the project or to the kernel between
//! the click and the start, the card waits for the user again, and tells what the project is now.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::git_run::RunIntegration;
use super::git_silence_tests::{commit, on_git};
use super::local_run_tests::{Fixture, git, task};
use super::managed::{Run, RunCtl};
use super::take_back::{self, CARD_BEFORE, NOT_BEGUN};
use super::wrap_up::{At, Pause};
use super::{approve, control, late, recovery, runs, stopping};
use crate::process::Spec;
use crate::process::pretend::{End, Pretend, in_dir, pretend};
use crate::repo;
use crate::util::TestDir;

const RUN: &str = "run_plan_a";
/// The last line of a member whose run was given back to its card.
const GIVEN_BACK: &str = "没有开始，方案回到了待批准";

/// A git command of the test itself, from a place that cannot wait.
fn git_now(dir: &Path, args: &[&str]) {
    let done = std::process::Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(done.status.success(), "{args:?}: {done:?}");
}

/// What the user does to the project.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Nothing,
    Commit,
    Branch,
}

impl Change {
    const ALL: [Change; 3] = [Change::Nothing, Change::Commit, Change::Branch];

    fn make(self, dir: &Path) {
        match self {
            Change::Nothing => {}
            Change::Commit => git_now(dir, &["commit", "-q", "--allow-empty", "-m", "the user's"]),
            Change::Branch => git_now(dir, &["checkout", "-q", "-B", "another"]),
        }
    }
}

/// When the kernel is closed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Closed {
    Never,
    /// The approval is stored, nothing else was done.
    Approved,
    /// The candidate is made, or could not be, and its run is not stored as begun.
    Making,
    /// The candidate is made, and the run waits for its member, who is busy.
    Waiting,
}

/// The second time an approval asks where the project is: the first answer is what is approved, the second what is begun.
const AGAIN: (usize, &[&str]) = (2, &["--symbolic-full-name"]);
const MAKING: (usize, &[&str]) = (1, &["worktree", "add"]);

/// Runs `then` at the `n`th command of Git that has these words, which goes on unless `end`.
fn at(dir: &Path, (n, words): (usize, &[&str]), then: impl Fn() + Send + Sync + 'static, end: bool) -> Pretend {
    let (here, asked) = (in_dir(dir, words), AtomicUsize::new(0));
    pretend(End::TimedOut, move |spec: &Spec| {
        here(spec) && {
            if asked.fetch_add(1, Ordering::SeqCst) + 1 == n {
                then();
            }
            end
        }
    })
}

/// All the database holds of sessions, cards, runs and threads.
type Stored = Arc<Mutex<Option<std::path::PathBuf>>>;

fn keep(f: &Fixture, stored: &Stored) -> impl Fn() + Send + Sync + 'static {
    let (file, stored) = (f.data.join("history.db"), stored.clone());
    move || {
        let copy = file.with_extension(format!("kept-{}", crate::util::uuid_prefix(12)));
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()]).unwrap();
        *stored.lock().unwrap() = Some(copy);
    }
}

/// The kernel that was closed at that moment starts again: only what was stored then is left, and the disk. What it
/// had made, for [`end`].
async fn restart(f: &Fixture, stored: &Stored) -> Vec<Arc<RunIntegration>> {
    let mut left = vec![];
    for (run, ctl) in f.state.orchestrator.registry().all() {
        left.extend(run.lock().await.integration.take());
        f.state.orchestrator.registry().remove(&ctl.run_id);
    }
    let copy = stored.lock().unwrap().take();
    if let Some(copy) = copy {
        let copy = copy.to_string_lossy().into_owned();
        let back = f.state.db.call(move |conn| {
            conn.execute("ATTACH ?1 AS kept", [copy])?;
            conn.execute_batch("PRAGMA foreign_keys = OFF")?;
            for table in ["messages", "app_settings", "thread_nodes", "delivery_events", "sessions"] {
                conn.execute_batch(&format!("DELETE FROM main.{table}; INSERT INTO main.{table} SELECT * FROM kept.{table};"))?;
            }
            conn.execute_batch("PRAGMA foreign_keys = ON; DETACH kept")?;
            Ok(())
        });
        back.await.unwrap();
    }
    f.state.db.call(runs::recover).await.unwrap();
    take_back::note_places(f.state.clone()).await;
    left
}

/// As [`Fixture::end`], with the candidates of a kernel that was closed.
async fn end(f: Fixture, left: Vec<Arc<RunIntegration>>) {
    for candidate in left {
        candidate.close(false).await.unwrap();
    }
    f.end().await;
}

/// Whether the run of the card is at work. That it was made from what was approved, or else that the card waits again
/// as it was before the click, tells where the project is, and is asked for nowhere else, is checked here every time.
/// The member is busy, so nobody is ever started here (with members who are: `begun_flow_tests`).
async fn works(f: &Fixture, dir: &Path, before: &Value, scene: &str) -> bool {
    let (plan, run) = (f.plan("plan_a").await, f.run(RUN).await.unwrap());
    if plan["status"] == "APPROVED" {
        assert!(f.state.orchestrator.registry().run(RUN).is_some(), "{scene}: approved, and nothing works: {run}");
        assert_eq!((&run["phase"], run[CARD_BEFORE].is_object()), (&json!("RUNNING"), true), "{scene}");
        assert!(!run["candidateSha"].as_str().unwrap_or_default().is_empty(), "{scene}");
        assert_eq!(run["candidateSha"], run["originalSha"], "{scene}: not from the commit that was approved");
        return true;
    }
    assert!(run[CARD_BEFORE].is_null(), "{scene}: still undecided: {run}");
    assert_eq!(plan["status"], "PENDING", "{scene}");
    let mut same = plan.clone();
    let told = same.as_object_mut().unwrap().remove(NOT_BEGUN).unwrap();
    assert_eq!(same, *before, "{scene}: the card is not what it was");
    assert!(told["why"].as_str().is_some_and(|w| !w.is_empty()), "{scene}: {told}");
    let now = (git(dir, &["symbolic-ref", "HEAD"]).await, git(dir, &["rev-parse", "HEAD"]).await);
    // The user may have gone on since; asked for when the card came back.
    assert!(told["branch"].is_string() && told["commit"].is_string(), "{scene}: {told}, now {now:?}");
    assert_eq!((&run["phase"], &run[NOT_BEGUN], &run["settled"]), (&json!("INTERRUPTED"), &json!(true), &json!(true)), "{scene}");
    assert!(f.state.orchestrator.registry().all().is_empty(), "{scene}");
    let sid = f.session.clone();
    let (session, threads) =
        f.state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_threads(conn, &sid)?))).await.unwrap();
    assert_eq!(session["planStatus"], "AWAITING_PLAN_APPROVAL", "{scene}");
    // Why it did not start, or that it did not. There is no candidate to look at.
    let said = |t: &Value| t["latestLine"].as_str().is_some_and(|line| !line.is_empty() && !line.contains("候选"));
    assert!(threads.iter().all(|t| t["status"] == "FAILED" && said(t)), "{scene}: {threads:?}");
    assert!(listed(f).await.is_empty(), "{scene}: the recovery list has it too");
    false
}

/// What the recovery list shows.
async fn listed(f: &Fixture) -> Vec<Value> {
    let sid = f.session.clone();
    let stored = f.state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_managed_runs(conn, Some(&sid))?)));
    let (session, runs) = stored.await.unwrap();
    recovery::previews(&f.state, &session, &runs).await.map_err(|e| e.message).unwrap()
}

async fn ready(label: &str) -> (Fixture, TestDir, Value) {
    let (f, dir) = on_git(label).await;
    f.card("plan_a", json!({})).await;
    let before = f.plan("plan_a").await;
    (f, dir, before)
}

/// Whatever the user does before, between and after, wherever the making of the candidate fails and whenever the
/// kernel is closed: approved means at work, and otherwise the next click on the card starts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_is_approved_only_while_its_run_works() {
    let mut count = 0;
    for between in Change::ALL {
        for fails in [false, true] {
            for closed in [Closed::Never, Closed::Approved, Closed::Making, Closed::Waiting] {
                // The candidate is not even tried when the project has moved, and no run waits that could be closed.
                if (between != Change::Nothing && (fails || closed == Closed::Making))
                    || (closed == Closed::Waiting && (fails || between != Change::Nothing))
                {
                    continue;
                }
                for after in Change::ALL {
                    count += 1;
                    let scene = format!("{between:?} between, making fails: {fails}, closed: {closed:?}, {after:?} after");
                    let (f, dir, before) = ready("take-back-any").await;
                    let stored = Stored::default();
                    let (kept, place) = (keep(&f, &stored), dir.to_path_buf());
                    let asked = at(
                        &dir,
                        AGAIN,
                        move || {
                            if closed == Closed::Approved {
                                kept();
                            }
                            between.make(&place);
                        },
                        false,
                    );
                    let kept = keep(&f, &stored);
                    let making = at(
                        &dir,
                        MAKING,
                        move || {
                            if closed == Closed::Making {
                                kept()
                            }
                        },
                        fails,
                    );
                    let mut left = vec![];
                    let said = f.approve("plan_a").await;
                    drop((asked, making));
                    if closed == Closed::Never {
                        let used = works(&f, &dir, &before, &scene).await;
                        assert_eq!(said.is_ok(), used, "{scene}: {said:?}");
                    } else {
                        left = restart(&f, &stored).await;
                    }
                    let used = works(&f, &dir, &before, &scene).await;
                    assert_eq!(used, between == Change::Nothing && !fails && closed == Closed::Never, "{scene}");
                    after.make(&dir);
                    if !used {
                        // Another click, for what the project is now.
                        f.approve("plan_a").await.unwrap_or_else(|e| panic!("{scene}: {e}"));
                        assert!(works(&f, &dir, &before, &scene).await, "{scene}");
                        let run = f.run(RUN).await.unwrap();
                        let now = (json!(git(&dir, &["symbolic-ref", "HEAD"]).await), json!(git(&dir, &["rev-parse", "HEAD"]).await));
                        assert_eq!((&run["phase"], &run[NOT_BEGUN]), (&json!("RUNNING"), &Value::Null), "{scene}");
                        assert_eq!((run["originalBranch"].clone(), run["originalSha"].clone()), now, "{scene}");
                        assert!(f.plan("plan_a").await[NOT_BEGUN].is_null(), "{scene}");
                    }
                    end(f, left).await;
                }
            }
        }
    }
    assert_eq!(count, 33);
}

// A: the branch moves at the moment of the click.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_moves_during_the_click_gives_the_approval_back() {
    let (f, dir, before) = ready("take-back-a").await;
    let place = dir.to_path_buf();
    let moving = at(&dir, AGAIN, move || Change::Commit.make(&place), false);
    let told = f.approve("plan_a").await.unwrap_err();
    drop(moving);
    let now = git(&dir, &["rev-parse", "HEAD"]).await;
    for part in ["审批后的仓库或基线已变化", "没有开始", "批准没有用掉", "回到了待批准", "分支 main", &now[..7], "重新批准"]
    {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!works(&f, &dir, &before, "A").await);
    let on_card = f.plan("plan_a").await[NOT_BEGUN].clone();
    assert_eq!((&on_card["branch"], &on_card["commit"]), (&json!("main"), &json!(now)));
    // Nothing was made of it, and it is not said to be on its way.
    assert_eq!(git(&dir, &["branch", "--list", "agentoffice/*"]).await, "");
    f.approve("plan_a").await.unwrap();
    assert!(works(&f, &dir, &before, "A").await);
    f.end().await;
}

// The other branch is at the very same commit: it is not what was approved either.
#[tokio::test(flavor = "multi_thread")]
async fn another_branch_at_the_same_commit_is_another_project_to_approve() {
    let (f, dir, before) = ready("take-back-branch").await;
    let (place, was) = (dir.to_path_buf(), git(&dir, &["rev-parse", "HEAD"]).await);
    let moving = at(&dir, AGAIN, move || Change::Branch.make(&place), false);
    let told = f.approve("plan_a").await.unwrap_err();
    drop(moving);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, was);
    assert!(told.contains("审批后的仓库或基线已变化") && told.contains("分支 another"), "{told}");
    assert!(!works(&f, &dir, &before, "branch").await);
    f.end().await;
}

// B: the candidate cannot be made, and then the user goes on working.
#[tokio::test(flavor = "multi_thread")]
async fn a_candidate_that_could_not_be_made_gives_the_approval_back() {
    let (f, dir, before) = ready("take-back-b").await;
    let failing = pretend(End::TimedOut, in_dir(&dir, &["worktree", "add"]));
    let told = f.approve("plan_a").await.unwrap_err();
    assert_eq!(failing.hits(), 1);
    drop(failing);
    assert!(told.contains("git 没有及时回应") && told.contains("回到了待批准"), "{told}");
    assert!(!works(&f, &dir, &before, "B").await);
    let now = commit(&dir, "用户.txt", "x\n").await;
    f.approve("plan_a").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["originalSha"], &run["cancelled"]), (&json!("RUNNING"), &json!(now), &Value::Null));
    f.end().await;
}

// C: the kernel is closed while the candidate is being made.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_closed_while_the_candidate_is_made_gives_the_approval_back() {
    let (f, dir, before) = ready("take-back-c").await;
    let stored = Stored::default();
    let closing = at(&dir, MAKING, keep(&f, &stored), false);
    f.approve("plan_a").await.unwrap();
    drop(closing);
    let left = restart(&f, &stored).await;
    assert!(!works(&f, &dir, &before, "C").await);
    let sid = f.session.clone();
    let messages = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let told = messages.last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(told.contains("批准没有用掉") && told.contains("重新批准"), "{told}");
    assert_eq!(f.state.db.call(runs::recover).await.unwrap(), 0, "told twice");
    f.approve("plan_a").await.unwrap();
    assert!(works(&f, &dir, &before, "C").await);
    end(f, left).await;
}

// What an earlier version left: an approved card whose run never began. "Done" is not said of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_used_up_for_nothing_by_an_earlier_version_waits_again() {
    let (f, dir, _) = ready("take-back-old").await;
    let sid = f.session.clone();
    let left = f.state.db.call(move |conn| {
        let run = json!({"sessionId": sid, "phase": "BLOCKED", "planId": "plan_a", "settled": true, "threadIds": [], "attempts": [], "workspaceKey": "x"});
        runs::save_run(conn, RUN, &run)?;
        let set = "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'APPROVED', '$.runId', ?1) WHERE id = 'msg_plan_a'";
        Ok(conn.execute(set, [RUN])?)
    });
    assert_eq!(left.await.unwrap(), 1);
    let told = f.approve("plan_a").await.unwrap_err();
    assert!(told.contains("回到了待批准"), "{told}");
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run(RUN).await.unwrap()["originalSha"], json!(git(&dir, &["rev-parse", "HEAD"]).await));
    // The run works now: the same click again is no other approval.
    f.approve("plan_a").await.unwrap();
    f.end().await;
}

// Two clicks at once: neither is told that the work has begun when it has not.
#[tokio::test(flavor = "multi_thread")]
async fn the_second_click_is_not_told_what_did_not_happen() {
    let (f, dir, before) = ready("take-back-two").await;
    let failing = pretend(End::TimedOut, in_dir(&dir, &["worktree", "add"]));
    let (one, two) = tokio::join!(f.approve("plan_a"), f.approve("plan_a"));
    assert!(one.is_err() && two.is_err(), "{one:?} {two:?}");
    // The second one had not seen that the first came to nothing: it is no approval of what the card shows now.
    assert_eq!(failing.hits(), 1);
    drop(failing);
    assert!(!works(&f, &dir, &before, "two").await);
    f.end().await;
}

// The program's own copy of a local folder: such a run keeps nobody from the folder, and the user's choice of
// members and the baseline of the stage are as before the click.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_folder_is_free_after_a_run_that_never_began() {
    let f = Fixture::new("take-back-local").await;
    let delivered = f.head().await;
    f.card("plan_a", json!({"previousStageSha": delivered})).await;
    std::fs::write(f.user.join("别的.txt"), "用户改的\n").unwrap();
    let before = f.plan("plan_a").await;
    let failing = pretend(End::TimedOut, in_dir(&f.mirror, &["worktree", "add"]));
    let another =
        json!({"id": "gemini", "name": "gemini", "displayName": "Gemini", "installed": true, "executablePath": "/fixture/gemini"});
    f.state.cli_store.write().unwrap().push(another);
    let edited = json!([{"id": "t1", "agentId": "gemini", "title": "改说明", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"]}]);
    let request = json!({"planId": "plan_a", "revisionCount": 0, "editedTasks": edited});
    let told = super::approve::as_shown(&f.state, &f.session, &request).await.unwrap_err();
    assert!(told.contains("回到了待批准") && !told.contains("分支"), "{told}");
    drop(failing);
    let mut plan = f.plan("plan_a").await;
    let left = plan.as_object_mut().unwrap().remove(NOT_BEGUN).unwrap();
    assert_eq!((&plan, &left["branch"]), (&before, &Value::Null));
    let run = f.run(RUN).await.unwrap();
    assert!(!recovery::undecided(&run));
    f.state.cli_store.write().unwrap().pop();
    f.approve("plan_a").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["tasks"][0]["agentId"]), (&json!("RUNNING"), &task()["agentId"]));
    f.end().await;
}

// The file of a stop may stay after it is stored. The stop was for the run that never began, not for the next one,
// which has the same id.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_of_the_run_that_never_began_does_not_reach_the_next_one() {
    let (f, dir, before) = ready("take-back-stop").await;
    let failing = pretend(End::TimedOut, in_dir(&dir, &["worktree", "add"]));
    f.approve("plan_a").await.unwrap_err();
    drop(failing);
    // Put down, and not stored: nobody knows yet whom it will reach.
    late::stop_reached(&f.state, &f.session, &[RUN.into()]);
    let told = f.approve("plan_a").await.unwrap_err();
    assert!(told.contains("还没有存好") && told.contains("再点批准"), "{told}");
    assert!(!works(&f, &dir, &before, "stop").await);
    // Stored, and the file stays.
    let stored = f.state.db.call(|conn| {
        let mut run = runs::get_run(conn, RUN)?.unwrap();
        run["cancelled"] = json!(true);
        runs::save_run(conn, RUN, &run)
    });
    stored.await.unwrap();
    f.approve("plan_a").await.unwrap();
    assert!(works(&f, &dir, &before, "stop").await);
    // The next kernel looks for what the last one put down.
    late::at_start(&f.data, &f.state.db).await.unwrap();
    assert_ne!(f.run(RUN).await.unwrap()["cancelled"], true);
    f.end().await;
}

// The user ends the only task before its member is free: that is their decision about the run, not a start that failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_the_user_ended_before_its_start_does_not_ask_again() {
    let (f, _dir, _) = ready("take-back-ended").await;
    f.approve("plan_a").await.unwrap();
    let thread = f.run(RUN).await.unwrap()["threadIds"][0].as_str().unwrap().to_string();
    control::intervene(&f.state, &thread, "abort", None).await.map_err(|e| e.message).unwrap();
    let ctl = f.state.orchestrator.registry().run(RUN).unwrap().1;
    let began = std::time::Instant::now();
    while !ctl.feedback.load(Ordering::SeqCst) {
        assert!(began.elapsed().as_secs() < 60, "the run does not end");
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    // Neither a click that comes late nor the next start of the program makes it a card that waits.
    f.approve("plan_a").await.unwrap();
    f.state.orchestrator.registry().remove(RUN);
    f.state.db.call(runs::recover).await.unwrap();
    f.approve("plan_a").await.unwrap();
    let (plan, run) = (f.plan("plan_a").await, f.run(RUN).await.unwrap());
    assert_eq!((&plan["status"], &run["blockReason"]), (&json!("APPROVED"), &json!("TASK_ENDED")), "{run}");
    assert!(run[CARD_BEFORE].is_null(), "{run}");
    f.end().await;
}

/// A new run, as the approval registers it: nobody else has it, and what comes of it is not known yet.
fn registered(f: &Fixture) -> Arc<RunCtl> {
    let (abort_tx, abort) = tokio::sync::watch::channel(false);
    let run = Run {
        run_id: RUN.into(),
        session_id: f.session.clone(),
        user_goal: "改说明".into(),
        thread_ids: vec![],
        feedback_emitted: false,
        workspace: String::new(),
        workspace_key: String::new(),
        policy: json!({}),
        supervisor_id: "claude".into(),
        tasks: vec![task()],
        threads: vec![],
        states: Default::default(),
        commits: Default::default(),
        locks: Default::default(),
        levels: Default::default(),
        cancelled: false,
        finalizing: false,
        evidence: Default::default(),
        integration: None,
        allow_auto_publish: false,
        abort,
        candidate_sha: String::new(),
        disable_prerequisites: false,
        not_begun: None,
        unstarted: vec![],
        stops: Default::default(),
    };
    let run = Arc::new(tokio::sync::Mutex::new(run));
    f.state.orchestrator.registry().insert(run, |order| RunCtl::new(RUN, &f.session, abort_tx, order)).unwrap()
}

// Whoever still waits to hear what a click came to hears it when the kernel is closed, and does not keep it open.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_that_waits_is_answered_when_the_kernel_is_closed() {
    let (f, _dir, _) = ready("take-back-closing").await;
    let ctl = registered(&f);
    let mut click = Box::pin(take_back::came_to(&f.state, &f.session, "plan_a"));
    let mut hears = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(click.as_mut().poll(&mut hears).is_pending(), "nothing is known yet");
    f.state.orchestrator.shut_down();
    assert_eq!(click.as_mut().poll(&mut hears), std::task::Poll::Ready(Err(take_back::CLOSING.to_string())));
    assert!(!ctl.answer(Ok(())), "the first answer counts");
    drop(click);
    f.end().await;
}

// Nobody is left then who would answer one that comes later.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_that_comes_when_the_kernel_was_closed_is_answered_at_once() {
    let (f, _dir, _) = ready("take-back-closed").await;
    f.state.orchestrator.shut_down();
    let ctl = registered(&f);
    let mut click = Box::pin(take_back::came_to(&f.state, &f.session, "plan_a"));
    let mut hears = std::task::Context::from_waker(std::task::Waker::noop());
    assert_eq!(click.as_mut().poll(&mut hears), std::task::Poll::Ready(Err(take_back::CLOSING.to_string())));
    assert!(!ctl.answer(Ok(())), "the first answer counts");
    drop(click);
    f.end().await;
}

/// The kernel is closed while the run waits for its member, and starts again; places are not noted yet.
async fn closed_while_waiting(f: &Fixture) -> (String, Vec<Arc<RunIntegration>>) {
    f.approve("plan_a").await.unwrap();
    let thread = f.run(RUN).await.unwrap()["threadIds"][0].as_str().unwrap().to_string();
    let mut left = vec![];
    for (run, ctl) in f.state.orchestrator.registry().all() {
        left.extend(run.lock().await.integration.take());
        f.state.orchestrator.registry().remove(&ctl.run_id);
    }
    (thread, left)
}

// The member of a run that is given back is told that, and nothing else on the way: not even for a moment that there
// is a candidate to look at. One of which a member was started is told as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_was_not_started_before_the_restart_is_told_what_its_card_says() {
    for (scene, launched, line) in
        [("not started", false, GIVEN_BACK), ("started", true, "执行中断，需核对候选，未自动重跑"), ("cancelled", false, GIVEN_BACK)]
    {
        let (f, _dir, _) = ready("take-back-line").await;
        let (thread, left) = closed_while_waiting(&f).await;
        let id = thread.clone();
        let lines = f.state.db.call(move |conn| {
            let mut run = runs::get_run(conn, RUN)?.unwrap();
            if launched {
                run["attempts"] = json!([{"threadId": id, "attempt": 1}]);
            }
            if scene == "cancelled" {
                run["cancelled"] = json!(true);
            }
            runs::save_run(conn, RUN, &run)?;
            conn.execute_batch(
                "CREATE TABLE told (line TEXT);
                 CREATE TRIGGER tell AFTER UPDATE ON thread_nodes BEGIN INSERT INTO told VALUES (new.latest_line); END;",
            )?;
            assert_eq!(runs::recover(conn).map_err(|e| e.message).unwrap(), 1);
            let mut told = conn.prepare("SELECT line FROM told")?;
            let lines = told.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
            Ok(lines)
        });
        assert_eq!(lines.await.unwrap(), [line], "{scene}");
        let now = f.state.db.call(move |conn| runs::get_thread(conn, &thread)).await.unwrap().unwrap();
        assert_eq!((&now["status"], &now["latestLine"]), (&json!("FAILED"), &json!(line)), "{scene}");
        let status = if launched { "APPROVED" } else { "PENDING" };
        assert_eq!(f.plan("plan_a").await["status"], status, "{scene}");
        end(f, left).await;
    }
}

// Where the project is gets written on the card that was put back, not on what has become of it while Git was asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_changed_while_git_was_asked_stays_as_it_is_now() {
    let changes = [
        ("untouched", ""),
        ("approved again", "json_remove(json_set(plan_payload_json, '$.status', 'APPROVED'), '$.notBegun')"),
        ("dismissed", "json_set(plan_payload_json, '$.status', 'REJECTED')"),
        ("revised", "json_set(plan_payload_json, '$.revisionCount', 1)"),
    ];
    for (scene, change) in changes {
        let (f, dir, _) = ready("take-back-changed").await;
        let (_, left) = closed_while_waiting(&f).await;
        f.state.db.call(runs::recover).await.unwrap();
        assert!(f.plan("plan_a").await[NOT_BEGUN]["commit"].is_null(), "{scene}");
        let (file, now) = (f.data.join("history.db"), Arc::new(Mutex::new(None::<String>)));
        let seen = now.clone();
        let asked = at(
            &dir,
            (1, &["--symbolic-full-name"]),
            move || {
                let conn = rusqlite::Connection::open(&file).unwrap();
                if !change.is_empty() {
                    let set = format!("UPDATE messages SET plan_payload_json = {change} WHERE id = 'msg_plan_a'");
                    assert_eq!(conn.execute(&set, []).unwrap(), 1);
                }
                let read = "SELECT plan_payload_json FROM messages WHERE id = 'msg_plan_a'";
                *seen.lock().unwrap() = Some(conn.query_row(read, [], |row| row.get(0)).unwrap());
            },
            false,
        );
        take_back::note_places(f.state.clone()).await;
        drop(asked);
        let changed: Value = serde_json::from_str(&now.lock().unwrap().take().expect("Git was not asked")).unwrap();
        let plan = f.plan("plan_a").await;
        if change.is_empty() {
            let place = (&json!("main"), &json!(git(&dir, &["rev-parse", "HEAD"]).await));
            assert_eq!((&plan[NOT_BEGUN]["branch"], &plan[NOT_BEGUN]["commit"]), place);
        } else {
            assert_eq!(plan, changed, "{scene}");
        }
        end(f, left).await;
    }
}

// The id of a run belongs to the run that has it. Only one that never began makes room, whatever the card says.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_does_not_take_the_id_of_a_run_that_is_there() {
    let (f, dir, before) = ready("take-back-taken").await;
    for never in [Value::Null, json!(false)] {
        let sid = f.session.clone();
        let there = json!({"sessionId": sid, "phase": "REVIEWED", "planId": "plan_a", "candidateBranch": "agentoffice/theirs",
            "threadIds": [], "attempts": [], "workspaceKey": "x", NOT_BEGUN: never});
        f.state.db.call(move |conn| runs::save_run(conn, RUN, &there)).await.unwrap();
        let was = f.run(RUN).await;
        let told = f.approve("plan_a").await;
        assert!(told.as_ref().is_err_and(|told| told.contains("方案运行标识缺失或已占用")), "{told:?}");
        assert_eq!((f.run(RUN).await, f.plan("plan_a").await), (was, before.clone()));
        assert!(f.state.orchestrator.registry().all().is_empty());
        assert_eq!(git(&dir, &["branch", "--list", "agentoffice/*"]).await, "");
    }
    f.end().await;
}

/// A confirmation nobody waits for that a stop overtakes, before anything of it is recorded or right after. `mark`: what
/// the record says of the user's approval by then, when that is another thing than was recorded. What the card says.
async fn overtaken(f: &Fixture, recorded: bool, mark: Option<Value>) -> Value {
    f.card("plan_a", json!({})).await;
    let mut request = json!({"planId": "plan_a", "revisionCount": 0});
    request["shown"] = super::shown::plan_card(&f.state, &f.session, "plan_a", None, &request).await.unwrap()["digest"].clone();
    let asked = stopping::Asked::now(&f.state, &f.session);
    let confirmed = stopping::on_behalf(asked, approve::approve_as(&f.state, &f.session, &request, stopping::Caller::Background));
    let refused = if recorded {
        let pause = Arc::new(Pause { at: At::Approved, reached: Default::default(), go: Default::default() });
        *f.state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
        let stop = async {
            let reached = tokio::time::timeout(std::time::Duration::from_secs(15), pause.reached.notified());
            reached.await.expect("must reach At::Approved");
            *f.state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
            if let Some(mark) = mark {
                let mut run = f.run(RUN).await.unwrap();
                run["userApproved"] = mark;
                f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
            }
            control::stop_session(&f.state, &f.session).await.unwrap();
            pause.go.notify_one();
        };
        tokio::join!(confirmed, stop).0
    } else {
        control::stop_session(&f.state, &f.session).await.unwrap();
        confirmed.await
    };
    assert_eq!(refused.unwrap_err().message, stopping::NOT_STARTED);
    assert_eq!(f.run(RUN).await.is_some(), recorded);
    let plan = f.plan("plan_a").await;
    assert_eq!(plan["status"], "PENDING");
    plan[NOT_BEGUN].clone()
}

/// The marks a record can have of the user's approval; `None` as the approval itself left it.
fn marks() -> [(bool, Option<Value>); 4] {
    [(false, None), (true, None), (true, Some(json!(true))), (true, Some(Value::Null))]
}

/// A card that a stop gave back says where a Git project was, whatever the record says of the user's approval.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_start_on_a_git_project_tells_its_place() {
    let mut told = vec![];
    for (recorded, mark) in marks() {
        let (f, dir) = on_git("take-back-stop-git").await;
        let said = overtaken(&f, recorded, mark.clone()).await;
        let now = git(&dir, &["rev-parse", "HEAD"]).await;
        if said != json!({"why": stopping::NOT_STARTED, "branch": "main", "commit": now}) {
            told.push(format!("recorded: {recorded}, mark: {mark:?}: {said}"));
        }
        f.end().await;
    }
    assert!(told.is_empty(), "{told:#?}");
}

/// Nor does the card of a local folder ever name a place: that would be the program's own copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_start_on_a_local_folder_tells_no_place() {
    let mut told = vec![];
    for (recorded, mark) in marks() {
        let f = Fixture::new("take-back-stop-local").await;
        let said = overtaken(&f, recorded, mark.clone()).await;
        if said != json!({"why": stopping::NOT_STARTED}) {
            told.push(format!("recorded: {recorded}, mark: {mark:?}: {said}"));
        }
        f.end().await;
    }
    assert!(told.is_empty(), "{told:#?}");
}
