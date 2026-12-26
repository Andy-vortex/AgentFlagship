//! Stops around the runs themselves (AB1): before one is registered, while it is handed to a member, and
//! while the user's own folder is written.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde_json::{Value, json};

use super::control::{intervene, stop_session};
use super::dispatch::{DispatchOptions, dispatch, not_started};
use super::local_publish_tests::{RUN, contents, three};
use super::local_run_tests::{Fixture, git, task};
use super::managed::{RunCtl, TaskState, get_thread};
use super::stopping::{self, Asked, Late, NOT_STARTED, Phase};
use super::{recovery, store};
use crate::local::writeback::TestHooks;
use crate::repo;

impl Fixture {
    async fn plan_status(&self) -> Value {
        let sid = self.session.clone();
        self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()["planStatus"].clone()
    }

    /// Waits until the run's result is posted.
    async fn over(&self, ctl: &RunCtl) {
        let posted = async {
            while !ctl.feedback.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), posted).await.expect("the run did not end");
    }

    /// `work`, asked for before the user stopped the session and carried out after.
    async fn overtaken<T>(&self, work: impl Future<Output = T>) -> T {
        let asked = Asked::now(&self.state, &self.session);
        stop_session(&self.state, &self.session).await.unwrap();
        stopping::on_behalf(asked, work).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_approved_just_before_the_stop_is_not_started() {
    let f = Fixture::new("ab-approve").await;
    f.card("plan_a", json!({})).await;
    assert_eq!(f.overtaken(f.approve("plan_a")).await.unwrap_err(), NOT_STARTED);
    assert_eq!(f.plan("plan_a").await["status"], "PENDING", "the card can be approved again");
    assert!(f.run(RUN).await.is_none());
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_asked_for_before_the_stop_does_not_become_a_run_after_it() {
    let f = Fixture::new("ab-dispatch").await;
    let sid = f.session.clone();
    f.state.db.call(move |conn| store::set_status(conn, &sid, "EXECUTING", Some(10.0))).await.unwrap();
    let opts = DispatchOptions { run_id: "run_late".into(), ..Default::default() };
    let tasks = [task()];
    let refused = f.overtaken(dispatch(&f.state, &f.session, &tasks, "改说明", opts)).await;
    assert_eq!(refused.unwrap_err(), NOT_STARTED);
    assert!(f.state.orchestrator.registry().all().is_empty(), "the run was registered");
    assert_eq!(f.plan_status().await, "IDLE");

    // A run that is recorded already ends as cancelled; one that was to be continued can be again.
    for (resumed, cancelled) in [(false, json!(true)), (true, Value::Null)] {
        let (sid, id) = (f.session.clone(), format!("run_{resumed}"));
        let rid = id.clone();
        f.state.db.call(move |conn| super::runs::save_run(conn, &rid, &json!({"sessionId": sid, "phase": "PREPARING"}))).await.unwrap();
        not_started(&f.state, &f.session, &id, resumed).await;
        let run = f.run(&id).await.unwrap();
        assert_eq!((&run["phase"], &run["cancelled"], &run["summary"]), (&json!("INTERRUPTED"), &cancelled, &json!(NOT_STARTED)));
    }
    f.end().await;
}

// One thread: this test gets the run's lock right after the scheduler, before the new worker's first
// answer from the database.
#[tokio::test]
async fn a_task_can_be_ended_from_the_moment_it_is_handed_out() {
    let f = Fixture::new("ab-handed-out").await;
    let gemini = json!({"id": "gemini", "name": "gemini", "displayName": "Gemini", "installed": true, "executablePath": "/fixture/gemini"});
    f.state.cli_store.write().unwrap().push(gemini);
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let registry = f.state.orchestrator.registry();
    let (run, ctl) = registry.run(RUN).unwrap();
    let tid = ctl.thread_ids().remove(0);
    loop {
        let run = run.lock().await;
        if run.states["t1"] == TaskState::Running {
            assert!(registry.runtime(&tid).is_some(), "handed out, and a stop finds nothing");
            break;
        }
        assert_eq!(run.states["t1"], TaskState::Pending);
        drop(run);
        tokio::task::yield_now().await;
    }
    assert_eq!(intervene(&f.state, &tid, "abort", None).await.unwrap()["status"], "FAILED");
    f.over(&ctl).await;
    assert_eq!(get_thread(&f.state, &tid).await.unwrap()["status"], "FAILED");
    assert_eq!(ctl.stops.ended_tasks(), ["t1"]);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_task_is_ended_without_cancelling_its_run() {
    let f = Fixture::new("ab-waiting").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (run, ctl) = f.state.orchestrator.registry().run(RUN).unwrap();
    let tid = ctl.thread_ids().remove(0);
    let ended = intervene(&f.state, &tid, "abort", None).await.unwrap();
    assert_eq!((&ended["status"], &ended["latestLine"]), (&json!("FAILED"), &json!("已由用户取消（未开始）")));
    assert_eq!(run.lock().await.states["t1"], TaskState::Failed);
    f.over(&ctl).await;
    let stored = f.run(RUN).await.unwrap();
    assert_eq!((&stored["phase"], &stored["endedTasks"], &stored["cancelled"]), (&json!("BLOCKED"), &json!(["t1"]), &Value::Null));
    let receipt = super::delivery::project(&stored);
    assert_eq!((&receipt["reason"], &receipt["attention"]), (&json!("TASK_ENDED"), &json!(false)), "{receipt}");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_to_write_back_that_was_overtaken_writes_nothing() {
    let f = Fixture::new("ab-click").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    let refused = f.overtaken(f.click("publish")).await.unwrap_err();
    assert_eq!(refused.message, NOT_STARTED);
    assert_eq!((contents(&f.user), &f.run(RUN).await.unwrap()["phase"]), (before, &json!("REVIEWED")));
    f.click("publish").await.unwrap();
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_the_users_own_write_back_says_so() {
    let f = Fixture::new("ab-own-click").await;
    f.delivered(three).await;
    let (reached, at) = mpsc::channel();
    let (go, wait) = mpsc::channel::<()>();
    let (first, wait) = (AtomicBool::new(true), Mutex::new(wait));
    f.faults(TestHooks {
        before_place: Some(Arc::new(move |_, _| {
            if first.swap(false, Ordering::SeqCst) {
                reached.send(()).unwrap();
                let _ = wait.lock().unwrap().recv();
            }
        })),
        ..Default::default()
    });
    let (clicked, halted) = {
        let mut clicked = std::pin::pin!(f.click("publish"));
        let placing = tokio::task::spawn_blocking(move || at.recv());
        tokio::select! {
            ended = &mut clicked => {
                f.faults(TestHooks::default());
                panic!("no file was put in place: {:?}", ended.map_err(|e| e.message));
            }
            placing = placing => placing.unwrap().unwrap(),
        }
        let halted = stop_session(&f.state, &f.session).await;
        drop(go);
        (clicked.await, halted.unwrap())
    };
    clicked.unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::OnItsWay]));
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["cancelled"]), (&json!("PUBLISHED"), &Value::Null));
    f.faults(TestHooks::default());
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_the_write_back_leaves_the_folder_alone() {
    let f = Fixture::new("ab-write-back").await;
    let before = contents(&f.user);
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (live, ctl) = f.state.orchestrator.registry().run(RUN).unwrap();
    let mut run = live.lock().await;
    let candidate = run.integration.clone().unwrap();
    assert_eq!(run.evidence["userApproved"], true);
    // Only the gate knows: the last look is the one with the project's lock in hand.
    assert_eq!(ctl.stops.stop(), Phase::Stopped);
    let (phase, told) = super::batch_review::write_back(&f.state, &mut run, &candidate, &Default::default()).await;
    assert_eq!((phase, contents(&f.user) == before), ("INTERRUPTED", true), "{told}");
    assert!(told.contains("本轮已取消") && run.cancelled, "{told}");
    drop(run);
    f.end().await;
}

/// A result of the run still waits for the database: going on from what is stored could have it done, and
/// paid, a second time.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_not_continued_while_a_result_of_it_waits_for_the_database() {
    let f = Fixture::new("ab-waits").await;
    f.delivered(three).await;
    let file = super::late::file_named(&f.state.data_dir, RUN);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let before = (f.run(RUN).await, contents(&f.user));
    let run = before.0.clone().unwrap();
    // A review of a kernel that is gone, which got no further than its file.
    let mut snapshot = run.clone();
    snapshot["stamp"] = json!(["another", 1]);
    snapshot["calls"].as_array_mut().unwrap().push(json!({"id": "paid", "role": "review", "status": "completed"}));
    let waits = json!({"kind": "run", "runId": RUN, "snapshot": snapshot, "message": null, "threads": []});
    for (text, why) in [(waits.to_string(), "等着存进数据库"), ("{\"kind\":\"run\",".into(), "补记读不了")] {
        std::fs::write(&file, text).unwrap();
        // What the card offers, what it says and what the click does are one thing.
        let card = recovery::inspect(&f.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
        assert_eq!(card["actions"], json!(["end"]), "{card}");
        let refused = f.click("publish").await.unwrap_err();
        assert_eq!(card["reason"], refused.message.as_str());
        assert!(refused.message.contains(why) && refused.message.contains(RUN), "{}", refused.message);
        assert!(refused.message.contains("“保留现场并结束”"), "{}", refused.message);
        assert_eq!((f.run(RUN).await, contents(&f.user)), before);
    }
    std::fs::remove_file(&file).unwrap();
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "PUBLISHED");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_offer_an_ended_task_again() {
    let f = Fixture::new("ab-restart").await;
    let run = f.delivered(three).await;
    let mut run = run.clone();
    run["phase"] = json!("INTERRUPTED");
    assert!(recovery::visible(&f.state, &run));
    let offered = recovery::inspect(&f.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
    assert!(offered["actions"].as_array().unwrap().len() > 1, "{offered}");
    run["endedTasks"] = json!(["t1"]);
    let shown = recovery::inspect(&f.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
    assert_eq!((&shown["actions"], &shown["tasks"][0]["status"]), (&json!(["end"]), &json!("blocked")), "{shown}");
    assert!(shown["tasks"][0]["reason"].as_str().unwrap().contains("不会重做"));
    for phase in ["BLOCKED", "NEEDS_REWORK"] {
        run["phase"] = json!(phase);
        run["review"]["passed"] = json!(false);
        run["endedTasks"] = json!([]);
        assert!(recovery::visible(&f.state, &run) && recovery::undecided(&run));
        run["endedTasks"] = json!(["t1"]);
        assert!(!recovery::visible(&f.state, &run) && !recovery::undecided(&run));
    }
    f.finished().await;
}

// The files are in the folder, and only the internal copy did not follow: nothing was cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_a_write_back_whose_copy_stays_behind_came_too_late() {
    let f = Fixture::new("ab-behind").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (live, ctl) = f.state.orchestrator.registry().run(RUN).unwrap();
    let mut run = live.lock().await;
    let opened = run.integration.clone().unwrap();
    three(&opened.execution_path);
    git(&opened.execution_path, &["add", "-A"]).await;
    git(&opened.execution_path, &["commit", "-q", "-m", "成员"]).await;
    let sha = git(&opened.execution_path, &["rev-parse", "HEAD"]).await;
    let base = super::git_run::Base {
        workspace: opened.workspace.to_string_lossy().into_owned(),
        repository: opened.repository.clone(),
        original_branch: opened.original_branch.clone(),
        original_sha: opened.original_head.clone(),
    };
    let candidate = super::git_run::RunIntegration::reconnect(&base, &opened.execution_path, &opened.candidate_branch, &sha).await.unwrap();
    run.candidate_sha = sha;
    let clicked = Arc::new(Mutex::new(None));
    let stray = f.mirror.join("stray.txt");
    let (slot, first, stops, handle) = (clicked.clone(), AtomicBool::new(true), ctl.clone(), tokio::runtime::Handle::current());
    let (state, sid, in_the_copy) = (f.state.clone(), f.session.clone(), stray.clone());
    f.faults(TestHooks {
        before_place: Some(Arc::new(move |_, _| {
            if first.swap(false, Ordering::SeqCst) {
                std::fs::write(&in_the_copy, "x\n").unwrap();
                let (state, sid) = (state.clone(), sid.clone());
                *slot.lock().unwrap() = Some(handle.spawn(async move { stop_session(&state, &sid).await }));
                while stops.stops.phase() != (Phase::Landing { wanted: true }) {
                    std::thread::yield_now();
                }
            }
        })),
        ..Default::default()
    });
    let (phase, told) = super::batch_review::write_back(&f.state, &mut run, &candidate, &Default::default()).await;
    let click = clicked.lock().unwrap().take().expect("no file was put in place");
    let halted = click.await.unwrap().unwrap();
    assert!(told.contains("没有跟上") && told.contains("来不及中止") && !told.contains("已取消"), "{told}");
    assert_eq!((phase, run.cancelled, ctl.stops.phase()), ("REVIEWED", false, Phase::Landed), "{told}");
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Written]));
    assert_eq!(std::fs::read(f.user.join("说明.txt")).unwrap(), "成员写的\r\n".as_bytes());
    assert_eq!(f.run(RUN).await.unwrap()["cancelled"], Value::Null);
    f.faults(TestHooks::default());
    std::fs::remove_file(stray).unwrap();
    candidate.close(false).await.unwrap();
    drop(run);
    f.state.orchestrator.registry().remove(RUN);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_can_still_be_ended_or_dismissed_after_a_stop() {
    for action in ["end", "dismiss"] {
        let f = Fixture::new(&format!("ab-{action}")).await;
        f.delivered(three).await;
        if action == "dismiss" {
            f.store(|run| {
                run["phase"] = json!("NEEDS_REWORK");
                run["review"] = json!({"passed": false, "reasons": ["不符合要求"]});
            })
            .await;
        }
        let done = f.overtaken(f.click(action)).await.unwrap_or_else(|e| panic!("{action} refused: {}", e.message));
        assert_eq!(done, json!({"ok": true, "duplicate": false}), "{action}");
        let run = f.run(RUN).await.unwrap();
        assert!(run["phase"] != "REVIEWED" && (action == "end" || run["dismissed"] == true), "{action}: {run}");
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_that_was_undone_is_not_called_written() {
    let f = Fixture::new("ab-undone").await;
    let before = contents(&f.user);
    let tid = f.delivered(three).await["taskThreads"]["t1"].as_str().unwrap().to_string();
    f.click("publish").await.unwrap();
    let refused = intervene(&f.state, &tid, "abort", None).await.unwrap_err();
    assert!(refused.code == Some("ALREADY_MERGED") && refused.message.contains("已经写回"), "{}", refused.message);
    f.undo().await.unwrap();
    assert!(contents(&f.user) == before);
    let refused = intervene(&f.state, &tid, "abort", None).await.unwrap_err();
    assert!(refused.code == Some("TASK_NOT_STOPPABLE") && !refused.message.contains("写回"), "{}", refused.message);
    f.finished().await;
}
