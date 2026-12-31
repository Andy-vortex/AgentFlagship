//! A write-back or an undo that stopped in the middle: it is ended before anything else happens to the
//! project, and what its user gave up is taken back, never carried on (`local::settle`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::{Fixture, git};
use super::{recovery_ops, runs, stages};
use crate::error::ApiError;
use crate::local::journal::{self, Journal, JournalState, OpStatus, Phase};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{settle, work};

pub(crate) fn cut(point: CrashPoint) -> TestHooks {
    TestHooks { crash: Some(point), ..Default::default() }
}

/// Every file is held by another program, for as long as this lasts.
pub(crate) fn held() -> TestHooks {
    TestHooks { fail_attempt: Some(Arc::new(|_, _| Some(std::io::Error::other("held")))), ..Default::default() }
}

/// Whether `journal` is what a write-back leaves behind that is cut off at `point`: the files before that one are
/// done, that one is as far as it was last put on record, and nothing is on record of those after it.
fn stands_at(journal: &Journal, point: CrashPoint) -> bool {
    let done = journal.ops.iter().take_while(|op| op.status == OpStatus::Done).count();
    let fresh = |phase: Phase| matches!(phase, Phase::M0 | Phase::D0 | Phase::A0 | Phase::C0);
    let mut rest = journal.ops[done..].iter();
    let at = rest.next().map(|op| (op.status, op.phase));
    let at =
        |k: usize, reached: fn(Phase) -> bool| done == k && at.is_some_and(|(status, phase)| status == OpStatus::Pending && reached(phase));
    let as_said = match point {
        CrashPoint::AfterJournal => at(0, fresh),
        CrashPoint::AfterDirRecorded => !journal.created_dirs.is_empty() && at(done, |p| p == Phase::A0),
        CrashPoint::AfterStaged(k) => at(k, |p| matches!(p, Phase::M0 | Phase::A0)),
        CrashPoint::AfterMovedAside(k) => at(k, |p| matches!(p, Phase::M1 | Phase::D0)),
        CrashPoint::AfterPlaced(k) => at(k, |p| matches!(p, Phase::M2 | Phase::A1)),
        CrashPoint::AfterOp(k) => at(k, |p| matches!(p, Phase::M3 | Phase::D1 | Phase::A2 | Phase::C0)),
        CrashPoint::BeforeFinish => done == journal.ops.len(),
        other => panic!("a write-back that nothing stops never comes to {other:?}"),
    };
    // Anything else that stops it takes it back at once, which is on record as well.
    journal.state == JournalState::Prepared && as_said && rest.all(|op| op.status == OpStatus::Pending && fresh(op.phase))
}

// Lives on the database thread of each fixture, where its busy handler runs.
thread_local!(static WRITER: RefCell<Option<Connection>> = const { RefCell::new(None) });

impl Fixture {
    /// Another process has made `change` and commits it once this kernel waits for the write lock.
    async fn written_meanwhile(&self, change: impl FnOnce(&Connection) + Send + 'static) {
        let data = self.state.data_dir.clone();
        self.state
            .db
            .call(move |conn| {
                let writer = crate::db::open_database(&data).unwrap().conn;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                change(&writer);
                WRITER.set(Some(writer));
                Ok(conn.busy_handler(Some(|_| WRITER.take().is_some_and(|writer| writer.execute_batch("COMMIT").is_ok())))?)
            })
            .await
            .unwrap();
    }

    /// Whether the kernel waited for that process, which is gone afterwards.
    async fn waited(&self) -> bool {
        let ask = |conn: &mut Connection| {
            let waited = WRITER.take().is_none();
            conn.busy_timeout(std::time::Duration::from_secs(5))?;
            Ok(waited)
        };
        self.state.db.call(ask).await.unwrap()
    }

    pub(crate) async fn store(&self, change: impl Fn(&mut Value)) {
        let mut run = self.run(RUN).await.unwrap();
        change(&mut run);
        self.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    }

    pub(crate) fn open_journals(&self) -> usize {
        std::fs::read_dir(self.mirror.parent().unwrap().join("journal")).map_or(0, |entries| entries.count())
    }

    /// Everything in the session, oldest first.
    pub(crate) async fn told(&self) -> Vec<String> {
        let sid = self.session.clone();
        let all = self.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
        all.iter().filter_map(|m| m["content"].as_str().map(str::to_string)).collect()
    }

    pub(crate) async fn said(&self, what: &str) -> bool {
        self.told().await.iter().any(|m| m.contains(what))
    }

    /// The user's click on the write-back, cut off at the point that `faults` name; they stay in force. Something
    /// else may stop it first, another program that has a file open for a moment is enough: then nothing is half
    /// written, and whatever the test goes on to say of that is about something else. So that ends the test here,
    /// with what the click and the session said.
    pub(crate) async fn cut_off(&self, faults: TestHooks) -> ApiError {
        let point = faults.crash.expect("a point to cut it off at");
        self.faults(faults);
        let error = match self.click("publish").await {
            Ok(done) => panic!("not cut off at {point:?}: it went through: {done}"),
            Err(error) => error,
        };
        if let Err(found) = self.is_cut_off_at(point).await {
            panic!("not cut off at {point:?}: {found}\n  the click: {error:?}\n  the session: {:#?}", self.told().await);
        }
        error
    }

    async fn is_cut_off_at(&self, point: CrashPoint) -> Result<(), String> {
        let (record, open) = (self.run(RUN).await.unwrap()["writeBack"].clone(), self.open_journals());
        if record["state"] != "unfinished" || open != 1 {
            return Err(format!("{open} journals are open, and the run has {record}"));
        }
        let dir = self.mirror.parent().unwrap().join("journal").join(record["id"].as_str().unwrap_or_default());
        let journal = journal::read(&dir).map_err(|e| format!("no journal of this run: {e}: {record}"))?;
        // With every file done, one step after that can fail by itself and leave it open: then it is told as held up.
        let held_up = !record["message"].as_str().unwrap().contains("可能写了一半");
        if !stands_at(&journal, point) || (point == CrashPoint::BeforeFinish && held_up) {
            let ops: Vec<_> = journal.ops.iter().map(|op| (&op.path, op.status, op.phase)).collect();
            return Err(format!("the journal is {:?} with {ops:?}, and the run has {record}", journal.state));
        }
        Ok(())
    }

    /// The user's click writes every file, and the copy cannot follow: a file that is not known there is in the way.
    /// Returns that one. As with `cut_off`, anything else that stops the click ends the test here.
    pub(crate) async fn written_but_behind(&self) -> PathBuf {
        let stray = self.mirror.join("挡路.txt");
        let block = stray.clone();
        self.faults(TestHooks { before_place: Some(Arc::new(move |_, _| std::fs::write(&block, "x").unwrap())), ..Default::default() });
        let error = self.click("publish").await.unwrap_err();
        self.faults(TestHooks::default());
        let record = self.run(RUN).await.unwrap()["writeBack"].clone();
        assert_eq!(record["state"], "written", "it was to be written, and only the copy behind\n  the click: {error:?}\n  {record}");
        stray
    }
}

const POINTS: [CrashPoint; 6] = [
    CrashPoint::AfterJournal,
    CrashPoint::AfterMovedAside(0),
    CrashPoint::AfterOp(0),
    CrashPoint::AfterOp(1),
    CrashPoint::AfterOp(2),
    CrashPoint::BeforeFinish,
];

// The end was stored while the journal stayed open, and the next start wrote the rest.
#[tokio::test(flavor = "multi_thread")]
async fn ending_a_half_written_run_takes_it_back_and_no_start_goes_on_with_it() {
    for (n, point) in POINTS.into_iter().enumerate() {
        let f = Fixture::new(&format!("l6-end-{n}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        f.cut_off(cut(point)).await;
        f.faults(TestHooks::default());
        assert_eq!(f.open_journals(), 1, "{n}");
        f.click("end").await.unwrap_or_else(|e| panic!("{n}: {}", e.message));
        assert_eq!(contents(&f.user), before, "{n}: not taken back");
        assert_eq!(f.open_journals(), 0, "{n}");
        let run = f.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], &run["writeBack"]["state"]), (&json!("ENDED"), &json!("restored")), "{n}");
        assert!(run["summary"].as_str().unwrap().contains("内容都恢复成写回之前的了"), "{n}: {}", run["summary"]);
        f.restart().await;
        assert_eq!(contents(&f.user), before, "{n}: a start went on with it");
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_cannot_be_ended_while_its_files_cannot_be_put_back() {
    let f = Fixture::new("l6-end-held").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.cut_off(cut(CrashPoint::AfterOp(1))).await;
    f.faults(held());
    let refused = f.click("end").await.unwrap_err();
    assert!(refused.message.contains("现在还不能结束这一轮") && refused.message.contains("停在半路"), "{}", refused.message);
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], run["cancelled"] == true), (&json!("REVIEWED"), false));
    f.faults(TestHooks::default());
    f.click("end").await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

// An outdated click changes nothing, in the folder neither.
#[tokio::test(flavor = "multi_thread")]
async fn an_outdated_end_takes_nothing_back() {
    let f = Fixture::new("l6-end-old").await;
    f.delivered(three).await;
    f.cut_off(cut(CrashPoint::AfterOp(1))).await;
    f.faults(TestHooks::default());
    let (half, shown) = (contents(&f.user), f.preview().await);
    f.store(|_| {}).await;
    let request = json!({"action": "end", "revision": shown["revision"], "expectedSha": shown["expectedSha"], "idempotencyKey": "old"});
    recovery_ops::confirm(&f.state, &f.session, RUN, &request).await.unwrap_err();
    assert_eq!((contents(&f.user), f.open_journals()), (half, 1));
    f.finished().await;
}

// Nobody can tell how far it came: the user is told so, and the run does not stay for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_journal_cannot_be_read_can_be_ended_and_says_why() {
    let f = Fixture::new("l6-end-unreadable").await;
    f.delivered(three).await;
    f.cut_off(cut(CrashPoint::AfterOp(0))).await;
    f.faults(TestHooks::default());
    let half = contents(&f.user);
    let id = f.run(RUN).await.unwrap()["writeBack"]["id"].as_str().unwrap().to_string();
    std::fs::write(f.mirror.parent().unwrap().join("journal").join(id).join("journal.json"), "{").unwrap();
    f.click("end").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!(run["phase"], "ENDED");
    assert!(run["writeBack"]["message"].as_str().unwrap().contains("请自己看一眼文件夹里的内容"), "{run}");
    assert_eq!(contents(&f.user), half, "something was changed without knowing what");
    f.finished().await;
}

// Everything is in the folder and only the copy is behind: ended, the result stays, and so does its undo.
#[tokio::test(flavor = "multi_thread")]
async fn ending_a_run_that_is_written_keeps_its_undo() {
    let f = Fixture::new("l6-end-written").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    let stray = f.written_but_behind().await;
    std::fs::remove_file(&stray).unwrap();
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "REVIEWED");
    f.click("end").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    let receipt = super::delivery::live(&run).await;
    assert_eq!((&receipt["reason"], &receipt["writeBack"]["undoAvailable"]), (&json!("CANCELLED"), &json!(true)), "{receipt}");
    assert!(receipt["writeBack"]["message"].as_str().unwrap().contains("撤销这次写回"), "{receipt}");
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

// Cancelled while it was written, then the power went. Half of it is taken back.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_that_was_cut_off_while_writing_is_taken_back_by_the_next_start() {
    for (n, point) in POINTS.into_iter().enumerate() {
        let f = Fixture::new(&format!("l6-cancelled-{n}")).await;
        let before = contents(&f.user);
        let run = f.delivered(three).await;
        let refused = f.cut_off(cut(point)).await;
        f.store(|run| {
            run["phase"] = json!("PUBLISHING");
            run["settled"] = json!(false);
            run["cancelled"] = json!(true);
            run["writeBack"]["state"] = json!("writing");
        })
        .await;
        f.restart().await;
        assert_eq!(contents(&f.user), before, "{n}: written after it was cancelled");
        assert_eq!(json!(f.head().await), run["originalSha"], "{n}");
        assert_eq!(f.open_journals(), 0, "{n}");
        let told = f.told().await;
        assert!(
            told.iter().any(|m| m.contains("已经写进去的，内容都恢复成写回之前的了")),
            "{n}: the user was not told\n  the click: {refused:?}\n  the session: {told:#?}"
        );
        f.finished().await;
    }
}

// The same, but every file was in already: it stays, the user is told, and can take it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_that_was_written_in_full_is_told_and_can_be_undone() {
    let f = Fixture::new("l6-cancelled-full").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.store(|run| {
        run["phase"] = json!("PUBLISHING");
        run["settled"] = json!(false);
        run["cancelled"] = json!(true);
        run["writeBack"]["state"] = json!("writing");
    })
    .await;
    f.restart().await;
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    assert!(f.said("成果已经写进你的文件夹").await);
    let run = f.run(RUN).await.unwrap();
    assert_eq!(super::delivery::live(&run).await["writeBack"]["undoAvailable"], true, "{run}");
    // A cut off undo of such a run is told by the start as well.
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.undo().await.unwrap_err();
    f.restart().await;
    assert_eq!(contents(&f.user), before);
    assert!(f.said("上次撤销被中断，现在已经接着做完").await);
    f.finished().await;
}

// Stopped while the kernel goes on writing: it is in the folder, so it does not count as cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_cancelled_while_it_is_written_says_so() {
    let f = Fixture::new("l6-cancelled-live").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (live, ctl) = f.state.orchestrator.registry().all().remove(0);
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
    let stop = ctl.clone();
    f.faults(TestHooks {
        before_place: Some(Arc::new(move |_, _| {
            stop.stops.stop();
            let _ = stop.abort.send(true);
        })),
        ..Default::default()
    });
    let (phase, told) = super::batch_review::write_back(&f.state, &mut run, &candidate, &Default::default()).await;
    assert_eq!(phase, "PUBLISHED", "{told}");
    assert!(told.contains("来不及中止") && told.contains("撤销这次写回") && !told.contains("已经取消"), "{told}");
    assert!(run.snapshot(phase, None).get("cancelled").is_none() && !ctl.stops.stopped());
    f.faults(TestHooks::default());
    candidate.close(false).await.unwrap();
    let id = run.run_id.clone();
    drop(run);
    f.state.orchestrator.registry().remove(&id);
    f.end().await;
}

// The copy took in a folder that was half undone.
#[tokio::test(flavor = "multi_thread")]
async fn a_sync_ends_a_cut_off_undo_first() {
    let f = Fixture::new("l6-sync-undo").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.undo().await.unwrap_err();
    let half = contents(&f.user);
    assert_ne!(half, before);
    // Not while it cannot be ended: the copy stays as it was.
    f.faults(held());
    let head = f.head().await;
    f.card("plan_b", json!({})).await;
    let refused = f.approve("plan_b").await.unwrap_err();
    assert!(refused.contains("停在半路"), "{refused}");
    assert_eq!(f.head().await, head, "half an undo went into the copy");
    f.faults(TestHooks::default());
    f.approve("plan_b").await.unwrap();
    assert_eq!(contents(&f.user), before, "the undo was not carried through");
    assert_eq!(f.open_journals(), 0);
    let tree = git(&f.mirror, &["-c", "core.quotePath=false", "ls-tree", "-r", "--name-only", "HEAD"]).await;
    assert_eq!(tree.lines().collect::<Vec<_>>(), before.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>());
    let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
    assert_eq!((&undo["state"], undo.get("copyBehind")), (&json!("undone"), None), "{undo}");
    assert!(f.said("上次撤销被中断，现在已经接着做完").await);
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    assert!(crate::local::jobs::drifted(&f.state.data_dir, &project, &Default::default()).await.unwrap().is_empty());
    f.finished().await;
}

// It no longer matches the plan on its card, so it can never be merged: it must not be written either.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_written_run_that_lost_its_approval_is_taken_back() {
    for restarted in [false, true] {
        let f = Fixture::new(&format!("l6-unapproved-{restarted}")).await;
        let before = contents(&f.user);
        f.delivered(three).await;
        let refused = f.cut_off(cut(CrashPoint::AfterOp(1))).await;
        f.faults(TestHooks::default());
        f.store(|run| run["revisionCount"] = json!(9)).await;
        if restarted {
            f.restart().await;
        } else {
            f.card("plan_b", json!({})).await;
            f.approve("plan_b").await.unwrap();
        }
        assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "{restarted}");
        let told = f.told().await;
        assert!(
            told.iter().any(|m| m.contains("已经写进去的，内容都恢复成写回之前的了")),
            "{restarted}\n  the click: {refused:?}\n  the session: {told:#?}"
        );
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_with_nothing_half_written_waits_for_no_other_process() {
    let f = Fixture::new("rm1-idle").await;
    f.delivered(three).await;
    f.written_meanwhile(|_| ()).await;
    settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
    assert!(!f.waited().await);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_another_process_stored_of_a_write_back_meanwhile_stays() {
    let f = Fixture::new("rm1-settled").await;
    f.delivered(three).await;
    f.cut_off(cut(CrashPoint::AfterOp(1))).await;
    f.faults(TestHooks::default());
    let mut run = f.run(RUN).await.unwrap();
    assert!(["writing", "unfinished"].contains(&run["writeBack"]["state"].as_str().unwrap()), "{run}");
    run["writeBack"]["state"] = json!("restored");
    run["writeBack"]["message"] = json!("另一个进程记下的");
    f.written_meanwhile(move |conn| drop(runs::save_run(conn, RUN, &run).unwrap())).await;
    settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
    assert!(f.waited().await);
    let kept = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!((&kept["state"], &kept["message"]), (&json!("restored"), &json!("另一个进程记下的")));
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_is_offered_once_and_a_last_stage_waits_for_no_other_process() {
    let f = Fixture::new("rm1-stage").await;
    let approved = |stages: Value| json!({"status": "APPROVED", "planningInfo": {"stage": 1}, "remainingStages": stages});
    f.card("plan_last", approved(json!([]))).await;
    f.card("plan_more", approved(json!([[super::local_run_tests::task()]]))).await;
    let sha = "a".repeat(40);

    f.written_meanwhile(|_| ()).await;
    stages::offer_next(&f.state, &f.session, "run_plan_last", &sha).await;
    assert!(!f.waited().await);

    let sid = f.session.clone();
    f.written_meanwhile(move |conn| {
        let card = crate::orchestrator::store::add_message(conn, &sid, ("claude", "主控"), "PLAN_APPROVAL_CARD", "下一阶段").unwrap();
        let plan = json!({"planId": "plan_theirs", "status": "PENDING", "previousPlanId": "plan_more"});
        conn.execute("UPDATE messages SET plan_payload_json = ?1 WHERE id = ?2", [plan.to_string(), card["id"].as_str().unwrap().into()])
            .unwrap();
    })
    .await;
    stages::offer_next(&f.state, &f.session, "run_plan_more", &sha).await;
    assert!(f.waited().await);
    let sid = f.session.clone();
    let all = f.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
    let next: Vec<&Value> =
        all.iter().map(|m| &m["planPayload"]).filter(|p| p["previousPlanId"] == "plan_more").map(|p| &p["planId"]).collect();
    assert_eq!(next, [&json!("plan_theirs")]);
    f.end().await;
}
