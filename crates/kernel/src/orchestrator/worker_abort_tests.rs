//! A stop at every point between a member's exit and the merge (AB1). The work is held at the point by
//! the lock it needs there, never by time.

use super::super::batch_review::merge;
use super::super::control::{Halted, intervene, stop_session};
use super::super::finish::finish;
use super::super::managed::{RunCtl, TaskState};
use super::super::stopping::{Late, Phase};
use super::super::{delivery, recovery, runs};
use super::tests::setup_lifecycle_fixture;
use super::*;

struct Bench {
    ws: util::TestDir,
    _data: util::TestDir,
    state: Shared,
    run: RunRef,
    ctl: Arc<RunCtl>,
    job: Option<Job>,
    rid: String,
    tid: String,
    sid: String,
    base: String,
}

fn exited(code: i64) -> RunOutcome {
    let exit = Exit { code: Some(code), timed_out: false, started: true };
    RunOutcome { exit, abandoned: None, setup_failed: None, prompt_chars: 0, too_long: None }
}

/// Something that has to happen; a failure, not a hanging test, when it does not.
async fn soon<T>(what: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), work).await.unwrap_or_else(|_| panic!("did not happen: {what}"))
}

impl Bench {
    async fn new(tag: &str) -> Bench {
        let (ws, data, state, run, job, rid, tid) = setup_lifecycle_fixture(tag).await;
        let (abort_tx, abort_rx) = watch::channel(false);
        let sid = {
            let mut r = run.lock().await;
            r.abort = abort_rx;
            r.allow_auto_publish = true;
            r.session_id.clone()
        };
        let registry = state.orchestrator.registry();
        let ctl = registry.insert(run.clone(), |o| RunCtl::new(&rid, &sid, abort_tx, o)).unwrap();
        registry.bind_thread(&tid, &rid);
        ctl.add_thread(&tid);
        let base = job.base.clone();
        Bench { ws, _data: data, state, run, ctl, job: Some(job), rid, tid, sid, base }
    }

    async fn thread(&self) -> Value {
        get_thread(&self.state, &self.tid).await.unwrap()
    }

    async fn stored(&self) -> Value {
        let rid = self.rid.clone();
        self.state.db.call(move |conn| runs::get_run(conn, &rid)).await.unwrap().unwrap()
    }

    async fn candidate(&self) -> Arc<super::super::git_run::RunIntegration> {
        self.run.lock().await.integration.clone().unwrap()
    }

    async fn abort(&self) -> crate::error::ApiResult<Value> {
        soon("an answer to the click", intervene(&self.state, &self.tid, "abort", None)).await
    }

    /// The member writes b.txt and its result is taken into the candidate.
    async fn deliver(&mut self) -> String {
        let job = self.job.take().unwrap();
        lifecycle_with(&self.state, self.run.clone(), job, |_s, _rt, _j, _t, ctx, _x, _p| async move {
            std::fs::write(ctx.execution_path.join("b.txt"), "hello\n").unwrap();
            exited(0)
        })
        .await;
        assert_eq!(self.thread().await["status"], "DONE");
        {
            // As in its review: the scheduler leaves it alone.
            let mut run = self.run.lock().await;
            run.states.insert("task1".into(), TaskState::Done);
            run.finalizing = true;
        }
        let sha = self.candidate().await.source_ref().await;
        assert_ne!(sha, self.base);
        sha
    }

    fn merged(&self) -> bool {
        self.ws.join("b.txt").exists()
    }
}

/// Starts the worker and holds it right after its exit, before anything of its result is collected.
async fn at_the_exit(
    b: &mut Bench,
    writes: bool,
) -> (tokio::task::JoinHandle<()>, tokio::sync::OwnedMutexGuard<super::super::managed::Run>, Arc<std::sync::atomic::AtomicUsize>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (state, run, job, seen) = (b.state.clone(), b.run.clone(), b.job.take().unwrap(), calls.clone());
    let work = tokio::spawn(async move {
        lifecycle_with(&state, run.clone(), job, |_s, _rt, _j, _t, ctx, _x, _p| {
            let (run, tx) = (run.clone(), tx.clone());
            let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                if writes {
                    std::fs::write(ctx.execution_path.join("b.txt"), "hello\n").unwrap();
                }
                if first {
                    let _ = tx.send(run.lock_owned().await).await;
                }
                exited(0)
            }
        })
        .await
    });
    let held = soon("the member's exit", rx.recv()).await.unwrap();
    (work, held, calls)
}

#[tokio::test]
async fn a_task_ended_while_its_result_is_collected_delivers_nothing() {
    let mut b = Bench::new("ab-collect").await;
    let (work, held, _) = at_the_exit(&mut b, true).await;
    let answer = b.abort().await.unwrap();
    assert_eq!((&answer["status"], &answer["reworkReason"]), (&json!("FAILED"), &json!("用户手动终止")));
    drop(held);
    soon("the worker's end", work).await.unwrap();
    let thread = b.thread().await;
    assert_eq!((thread["status"].as_str(), thread["receipt"]["status"].as_str()), (Some("FAILED"), Some("FAILED")), "{thread}");
    assert_eq!(thread["receipt"]["summary"], "任务已被用户手动终止");
    assert_eq!(b.candidate().await.source_ref().await, b.base, "the ended task is in the candidate");

    // The run goes on to an end of its own: not merged, not "cancelled", and nothing to redo.
    b.run.lock().await.states.insert("task1".into(), TaskState::Failed);
    soon("the run's end", finish(&b.state, b.run.clone())).await;
    let run = b.stored().await;
    assert_eq!((&run["phase"], &run["endedTasks"]), (&json!("BLOCKED"), &json!(["task1"])), "{run}");
    assert!(run.get("cancelled").is_none() && !b.merged(), "{run}");
    assert!(run["summary"].as_str().unwrap().contains("你中止了“task-1”，所以这一轮不会合入。"), "{run}");
    let receipt = delivery::project(&run);
    assert_eq!(
        (&receipt["reason"], &receipt["integration"], &receipt["attention"]),
        (&json!("TASK_ENDED"), &json!("none"), &json!(false)),
        "{receipt}"
    );
    assert!(!recovery::visible(&b.state, &run));
}

#[tokio::test]
async fn a_task_ended_while_its_result_is_collected_is_not_tried_again() {
    let mut b = Bench::new("ab-rework").await;
    // Nothing written: the member's result is sent back for a second attempt.
    let (work, held, calls) = at_the_exit(&mut b, false).await;
    b.abort().await.unwrap();
    drop(held);
    soon("the worker's end", work).await.unwrap();
    let thread = b.thread().await;
    assert_eq!((thread["status"].as_str(), thread["attempt"].as_i64(), calls.load(Ordering::SeqCst)), (Some("FAILED"), Some(1), 1));

    // Without the click it is: the test above it does not pass by itself.
    let mut b = Bench::new("ab-rework-2").await;
    let (work, held, calls) = at_the_exit(&mut b, false).await;
    drop(held);
    soon("the worker's end", work).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_task_that_is_being_handed_in_can_no_longer_be_ended_alone() {
    let mut b = Bench::new("ab-staging").await;
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let (work, held, _) = at_the_exit(&mut b, true).await;
    drop(held);
    soon("the settled result", async {
        while b.run.lock().await.attempts().first().is_none_or(|a| a["receipt"] != "PASSED") {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let refused = b.abort().await.unwrap_err();
    assert_eq!((refused.status.as_u16(), refused.code), (409, Some("TASK_NOT_STOPPABLE")), "{}", refused.message);
    drop(steps);
    soon("the worker's end", work).await.unwrap();
    assert_eq!(b.thread().await["status"], "DONE", "refused, and stopped all the same");
    assert!(b.ctl.stops.ended_tasks().is_empty() && b.stored().await.get("endedTasks").is_none());
}

#[tokio::test]
async fn a_task_ended_before_its_worker_began_starts_nothing() {
    let mut b = Bench::new("ab-early").await;
    b.state.orchestrator.registry().add_runtime(Arc::new(Runtime::new(&b.tid, &b.sid, "task1")));
    assert_eq!(b.abort().await.unwrap()["status"], "FAILED");
    let job = b.job.take().unwrap();
    let started = Arc::new(AtomicBool::new(false));
    lifecycle_with(&b.state, b.run.clone(), job, |_s, _rt, _j, _t, _c, _x, _p| {
        let started = started.clone();
        async move {
            started.store(true, Ordering::SeqCst);
            exited(0)
        }
    })
    .await;
    let thread = b.thread().await;
    assert!(!started.load(Ordering::SeqCst), "the ended task was started");
    assert_eq!((&thread["status"], &thread["reworkReason"]), (&json!("FAILED"), &json!("用户手动终止")));
    assert!(b.state.orchestrator.registry().runtime(&b.tid).is_none());
}

#[tokio::test]
async fn a_click_during_the_review_is_answered_at_once_and_truthfully() {
    let mut b = Bench::new("ab-review").await;
    b.deliver().await;
    b.ctl.set_finalizing(true);
    let review = b.run.lock().await;
    let refused = b.abort().await.unwrap_err();
    assert_eq!((refused.status.as_u16(), refused.code), (409, Some("TASK_NOT_STOPPABLE")));
    assert!(refused.message.contains("全部停止"), "{}", refused.message);
    drop(review);
    assert_eq!(b.thread().await["status"], "DONE");
}

/// Merges on a task of its own and returns once the merge has begun and waits for `candidate`'s lock.
async fn merging(b: &Bench, sha: &str) -> tokio::task::JoinHandle<(&'static str, bool, String)> {
    let (state, run, candidate, sha) = (b.state.clone(), b.run.clone(), b.candidate().await, sha.to_string());
    let work = tokio::spawn(async move {
        let mut run = run.lock_owned().await;
        merge(&state, &mut run, &candidate, &sha).await
    });
    soon("the merge", b_phase(b, Phase::Landing { wanted: false })).await;
    work
}

async fn b_phase(b: &Bench, phase: Phase) {
    while b.ctl.stops.phase() != phase {
        tokio::task::yield_now().await;
    }
}

async fn stopping_all(b: &Bench) -> tokio::task::JoinHandle<crate::error::ApiResult<Halted>> {
    let (state, sid) = (b.state.clone(), b.sid.clone());
    let click = tokio::spawn(async move { stop_session(&state, &sid).await });
    soon("the stop reaching the merge", b_phase(b, Phase::Landing { wanted: true })).await;
    click
}

#[tokio::test]
async fn a_stop_during_the_merge_waits_and_says_that_it_came_too_late() {
    let mut b = Bench::new("ab-merge").await;
    let sha = b.deliver().await;
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = stopping_all(&b).await;
    assert!(!click.is_finished(), "answered before the outcome was known");
    drop(steps);
    let (phase, keep, told) = soon("the merge", work).await.unwrap();
    assert_eq!((phase, keep), ("PUBLISHED", false));
    assert!(told.contains("已经合入，来不及中止"), "{told}");
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Merged]));
    assert!(b.merged());
    let run = b.stored().await;
    assert!(run.get("cancelled").is_none(), "merged and cancelled: {run}");
    let snapshot = b.run.lock().await.snapshot(phase, None);
    assert!(snapshot.get("cancelled").is_none(), "{snapshot}");
    // One member's task: the same answer.
    assert_eq!(b.abort().await.unwrap_err().code, Some("ALREADY_MERGED"));
}

#[tokio::test]
async fn a_stop_during_a_merge_that_fails_holds() {
    let mut b = Bench::new("ab-merge-fails").await;
    let sha = b.deliver().await;
    std::fs::write(b.ws.join("a.txt"), "the user's own edit\n").unwrap();
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = stopping_all(&b).await;
    drop(steps);
    let (phase, _, told) = soon("the merge", work).await.unwrap();
    assert_eq!((phase, told.as_str()), ("INTERRUPTED", "本轮已取消，未合入。"));
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (true, vec![]));
    assert_eq!(b.stored().await["cancelled"], true);
    assert!(!b.merged());
}

// The merge goes through and Git answers nothing after it (its own hook takes HEAD away): nobody can say
// that the run was stopped.
#[tokio::test]
async fn a_stop_during_a_merge_nobody_can_confirm_is_not_promised() {
    let mut b = Bench::new("ab-unsure").await;
    let sha = b.deliver().await;
    let git = b.ws.join(".git");
    let hook = git.join("hooks").join("post-merge");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nmv .git/HEAD .git/HEAD.away\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = stopping_all(&b).await;
    drop(steps);
    let (phase, keep, told) = soon("the merge", work).await.unwrap();
    std::fs::rename(git.join("HEAD.away"), git.join("HEAD")).expect("the hook did not run");
    assert!(b.merged());
    assert_eq!((phase, keep), ("REVIEWED", true));
    assert!(told.contains("没能确认有没有合入"), "{told}");
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Unsure]));
    assert!(b.stored().await.get("cancelled").is_none() && !b.run.lock().await.cancelled);
    // Not by a later click either, nor by the end of the run.
    assert_eq!((b.ctl.stops.stop(), b.ctl.stops.close()), (Phase::Unsure, true));
}

#[tokio::test]
async fn nothing_is_merged_after_a_stop_was_answered() {
    let mut b = Bench::new("ab-stopped").await;
    let sha = b.deliver().await;
    assert!(stop_session(&b.state, &b.sid).await.unwrap().stopped);
    let candidate = b.candidate().await;
    let (phase, _, _) = {
        let mut run = b.run.lock().await;
        merge(&b.state, &mut run, &candidate, &sha).await
    };
    assert_eq!(phase, "INTERRUPTED");
    assert!(!b.merged() && b.stored().await["phase"] != "PUBLISHING");
}

// The stop comes after the finish has looked at it for the last time and before the result is stored.
#[tokio::test]
async fn the_end_of_a_run_is_the_stop_when_that_came_first() {
    let b = Bench::new("ab-close").await;
    b.run.lock().await.states.insert("task1".into(), TaskState::Done);
    assert_eq!(b.ctl.stops.stop(), Phase::Stopped);
    soon("the run's end", finish(&b.state, b.run.clone())).await;
    let run = b.stored().await;
    assert_eq!((&run["phase"], &run["cancelled"]), (&json!("INTERRUPTED"), &json!(true)), "{run}");
    assert_eq!(delivery::project(&run)["reason"], "CANCELLED");
}
