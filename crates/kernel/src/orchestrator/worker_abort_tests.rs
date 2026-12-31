//! A stop at every point between a member's exit and the merge (AB1). The work is held at the point by
//! the lock it needs there, never by time.

use std::path::Path;

use super::super::batch_review::merge;
use super::super::control::{Halted, intervene, stop_session};
use super::super::finish::finish;
use super::super::managed::{RunCtl, TaskState};
use super::super::stopping::{Late, Phase};
use super::super::{delivery, dispatch, late, recovery, runs};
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

fn lock(data: &std::path::Path) -> rusqlite::Connection {
    let other = crate::db::open_database(data).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    other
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

    /// The kernel's own connection notices another writer at once.
    async fn quick(&self) {
        self.state.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
    }

    /// Another process has the write lock until its transaction ends.
    async fn locked(&self) -> rusqlite::Connection {
        self.quick().await;
        lock(&self.state.data_dir)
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
        merge(&state, &mut run, &candidate, &sha, &Default::default()).await
    });
    soon("the merge", b_phase(b, Phase::Landing { wanted: false })).await;
    work
}

/// As [`merging`], but returns while the merge is being recorded, which waits for the database.
async fn recording(b: &Bench, sha: &str) -> tokio::task::JoinHandle<(&'static str, bool, String)> {
    let (state, run, candidate, sha) = (b.state.clone(), b.run.clone(), b.candidate().await, sha.to_string());
    let work = tokio::spawn(async move {
        let mut run = run.lock_owned().await;
        merge(&state, &mut run, &candidate, &sha, &Default::default()).await
    });
    soon("the record of the merge", b_phase(b, Phase::Recording { wanted: false })).await;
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
    // With Git's own words: it may have left something in the folder.
    let why = format!("本轮已取消，未合入。项目文件夹里有没提交的改动 ({})", candidate.candidate_branch);
    assert_eq!((phase, told), ("INTERRUPTED", why));
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (true, vec![]));
    assert_eq!(b.stored().await["cancelled"], true);
    assert!(!b.merged());
}

/// The merge cannot be recorded, so there is none; a stop that came while it was tried holds.
#[tokio::test]
async fn a_stop_while_the_merge_cannot_be_recorded_holds() {
    for stop in [false, true] {
        let mut b = Bench::new(&format!("ab-unrecorded-{stop}")).await;
        let sha = b.deliver().await;
        let refuse = "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.app_settings \
                      WHEN json_extract(NEW.value_json, '$.phase') = 'PUBLISHING' BEGIN SELECT RAISE(ABORT, 'refused'); END";
        b.state.db.call(move |conn| Ok(conn.execute_batch(refuse)?)).await.unwrap();
        // The database answers nothing until the stop is there.
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        let db = b.state.clone();
        let held = tokio::spawn(async move {
            let job = move |_: &mut rusqlite::Connection| {
                let _ = wait.recv();
                Ok(())
            };
            db.db.call(job).await
        });
        tokio::task::yield_now().await;
        let work = recording(&b, &sha).await;
        if stop {
            assert_eq!(b.ctl.stops.stop(), Phase::Recording { wanted: true });
        }
        go_on.send(()).unwrap();
        held.await.unwrap().unwrap();
        let (phase, keep, told) = soon("the merge", work).await.unwrap();
        let begins = if stop { "本轮已取消，未合入。" } else { "主控验收通过，尚未合入。" };
        assert_eq!((phase, keep), (if stop { "INTERRUPTED" } else { "REVIEWED" }, true));
        assert!(told.starts_with(begins) && told.contains("没法先记下这次合入"), "{told}");
        assert_eq!((b.merged(), b.run.lock().await.cancelled), (false, stop));
    }
}

/// Another process holds the write lock when the merge is to be recorded, and the user stops the run before
/// it lets go: the record is made, the merge is not begun, and the stop is not said to be too late.
#[tokio::test]
async fn a_stop_while_the_merge_waits_to_be_recorded_keeps_it_from_beginning() {
    let mut b = Bench::new("ab-recording").await;
    let sha = b.deliver().await;
    let writer = b.locked().await;
    let work = recording(&b, &sha).await;
    let (state, sid) = (b.state.clone(), b.sid.clone());
    let click = tokio::spawn(async move { stop_session(&state, &sid).await });
    soon("the stop reaching the record", b_phase(&b, Phase::Recording { wanted: true })).await;
    assert!(!work.is_finished() && !click.is_finished());
    writer.execute_batch("COMMIT").unwrap();
    let (phase, keep, told) = soon("the end of the merge", work).await.unwrap();
    assert_eq!((phase, keep, told.as_str()), ("INTERRUPTED", true, "本轮已取消，未合入。"));
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (true, vec![]));
    let run = b.stored().await;
    assert_eq!((&run["publishIntent"], &run["cancelled"]), (&json!(sha), &json!(true)), "{run}");
    assert_eq!((b.merged(), b.candidate().await.source_ref().await), (false, sha), "merged, or the candidate is gone");
}

/// The member has ended while others hold the run and the database's write lock: its usage is kept already,
/// so a kernel that ends now loses nothing.
#[tokio::test]
async fn the_usage_of_a_member_is_kept_before_its_run_is_waited_for() {
    let mut b = Bench::new("ab-usage").await;
    b.quick().await;
    let (state, run, job, data) = (b.state.clone(), b.run.clone(), b.job.take().unwrap(), b.state.data_dir.clone());
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let work = tokio::spawn(async move {
        lifecycle_with(&state, run.clone(), job, |state, _rt, job, thread, _ctx, _x, _p| {
            let (run, tx, data) = (run.clone(), tx.clone(), data.clone());
            async move {
                super::super::usage::worker_prompt(&state, &job, &thread, "hello prompt").await;
                let _ = tx.send((run.lock_owned().await, lock(&data))).await;
                exited(1)
            }
        })
        .await
    });
    let (held, writer) = soon("the member's exit", rx.recv()).await.unwrap();
    let kept = || std::fs::read_dir(b.state.data_dir.join("late-verdicts")).map_or(0, |d| d.count());
    let there = async {
        while kept() == 0 {
            tokio::task::yield_now().await;
        }
    };
    soon("the usage in its file", there).await;
    writer.execute_batch("COMMIT").unwrap();
    drop(held);
    soon("the worker's end", work).await.unwrap();
    let sql = "SELECT count(*) FROM task_token_telemetry WHERE phase = 'worker'";
    let rows = b.state.db.call(move |conn| Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))?)).await.unwrap();
    assert_eq!((rows, kept()), (1, 0));
}

/// The delivery waits for the database while its run goes on and is stored again and again: it is a
/// delivery all the same, and is stored once.
#[tokio::test]
async fn a_delivery_that_waits_for_the_database_is_not_taken_for_a_failure() {
    let mut b = Bench::new("ab-waits").await;
    let job = b.job.take().unwrap();
    b.quick().await;
    let slot = Arc::new(std::sync::Mutex::new(None));
    let (writer, data) = (slot.clone(), b.state.data_dir.clone());
    let work = lifecycle_with(&b.state, b.run.clone(), job, |_s, _rt, _j, _t, ctx, _x, _p| {
        *writer.lock().unwrap() = Some(lock(&data));
        async move {
            std::fs::write(ctx.execution_path.join("b.txt"), "hello\n").unwrap();
            exited(0)
        }
    });
    soon("the worker's end", work).await;
    dispatch::worker_ended(&b.state, &b.run, "task1".into()).await;
    assert_ne!(b.thread().await["status"], "DONE", "the lock was not held");
    assert_eq!(b.run.lock().await.states["task1"], TaskState::Done, "a delivery was taken for a failure");
    assert!(late::held_up(&b.state, &b.rid, "").await.is_some());
    let receipt = late::waiting_receipt(&b.state, &b.rid, &b.tid).await.unwrap();
    assert_eq!(receipt["status"], "PASSED");

    slot.lock().unwrap().take().unwrap().execute_batch("COMMIT").unwrap();
    // The run's own next steps are stored before the delivery.
    for phase in ["RUNNING", "REVIEWING"] {
        let run = b.run.lock().await;
        super::super::managed::persist_logged(&b.state, &run, phase).await;
    }
    soon("the delivery in the database", async {
        while late::file_named(&b.state.data_dir, &b.rid).exists() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let thread = b.thread().await;
    assert_eq!((&thread["status"], &thread["receipt"]), (&json!("DONE"), &receipt), "{thread}");
    let run = b.stored().await;
    assert_eq!((&run["phase"], run["attempts"].as_array().map(Vec::len)), (&json!("REVIEWING"), Some(1)), "{run}");

    soon("the run's end", finish(&b.state, b.run.clone())).await;
    let run = b.stored().await;
    assert!(!run["summary"].as_str().unwrap().contains("未交付"), "{run}");
}

/// The write lock is taken when the run ends, for a moment or for longer than anybody waits: the verdict is
/// in a file before that, is told once, is stored once, and what stays of its file changes nothing.
#[tokio::test]
async fn the_verdict_of_a_run_that_ends_while_the_database_is_busy_is_kept() {
    for gives_up in [false, true] {
        let mut b = Bench::new("ab-verdict").await;
        b.deliver().await;
        b.run.lock().await.finalizing = false;
        let mut events = b.state.hub.tap_for_test();
        let mut told = move || {
            let all = std::iter::from_fn(|| events.try_recv().ok()).filter(|e| e["type"] == "MESSAGE_ADDED");
            all.map(|e| e["message"].clone()).filter(|m| m["type"] == "EXECUTION_FEEDBACK").collect::<Vec<_>>()
        };
        let file = late::file_named(&b.state.data_dir, &b.rid);
        let writer = b.locked().await;
        let meanwhile = async {
            let verdict = loop {
                if let Ok(bytes) = std::fs::read(&file)
                    && bytes.windows(20).any(|w| w == b"\"EXECUTION_FEEDBACK\"")
                {
                    break bytes;
                }
                tokio::task::yield_now().await;
            };
            if !gives_up {
                writer.execute_batch("COMMIT").unwrap();
            }
            verdict
        };
        let ending = async { tokio::join!(finish(&b.state, b.run.clone()), meanwhile) };
        let ((), verdict) = soon("the end of the run", ending).await;
        assert!(b.ctl.feedback.load(Ordering::SeqCst) && b.run.lock().await.feedback_emitted, "the run is not given back");
        let first = told();
        assert_eq!(first.len(), 1, "{gives_up}: told once: {first:?}");
        assert_eq!(b.stored().await["feedbackId"] == first[0]["id"], !gives_up, "{gives_up}: the lock was not held");
        if gives_up {
            assert!(late::held_up(&b.state, &b.rid, "").await.is_some());
            writer.execute_batch("COMMIT").unwrap();
        }
        soon("the verdict in the database", async {
            while file.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let sid = b.sid.clone();
        let said = async || {
            let sid = sid.clone();
            let all = b.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
            all.into_iter().filter(|m| m["type"] == "EXECUTION_FEEDBACK").map(|m| m["id"].clone()).collect::<Vec<_>>()
        };
        let run = b.stored().await;
        assert_eq!((said().await, &run["feedbackId"]), (vec![first[0]["id"].clone()], &first[0]["id"]), "{gives_up}: {run}");
        assert_eq!((&run["phase"], &run["settled"]), (&json!("BLOCKED"), &json!(true)), "{gives_up}: {run}");
        // The next start finds the file again.
        std::fs::write(&file, verdict).unwrap();
        late::at_start(&b.state.data_dir, &b.state.db).await.unwrap();
        assert!(!file.exists());
        assert_eq!((b.stored().await, said().await.len()), (run, 1), "{gives_up}: read again, it changed something");
    }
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
        merge(&b.state, &mut run, &candidate, &sha, &Default::default()).await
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

// ---- the start of a member's CLI ----

/// Makes the member's CLI one that would write `ran-on.flag` only after 20 s, and returns that file.
fn slow_cli(b: &mut Bench) -> std::path::PathBuf {
    let dir = b._data.join("cli");
    std::fs::create_dir_all(&dir).unwrap();
    let (script, ran_on) = (dir.join("fake-cli.js"), dir.join("ran-on.flag"));
    let flag = json!(ran_on.to_string_lossy());
    std::fs::write(&script, format!("setTimeout(() => {{ require('fs').writeFileSync({flag}, 'x'); process.exit(0); }}, 20000);\n"))
        .unwrap();
    #[cfg(windows)]
    let cli = {
        let shim = dir.join("fake-cli.cmd");
        let content = "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\fake-cli.js\" %*\r\n";
        std::fs::write(&shim, content).unwrap();
        shim
    };
    #[cfg(unix)]
    let cli = {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("fake-cli");
        std::fs::write(&bin, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    };
    let job = b.job.as_mut().unwrap();
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(cli.to_string_lossy());
    ran_on
}

/// Waits for the line the executor writes right before it looks at the stop for the last time and starts
/// the process.
async fn at_the_start(b: &Bench) {
    soon("the start", async {
        while !b.state.orchestrator.registry().runtime(&b.tid).is_some_and(|rt| rt.log().contains("<prompt (")) {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

// The process is held back by the kernel's own spawn lock, so the click finds neither a terminal to stop
// nor anyone who listens for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_ended_while_its_executor_starts_does_not_run_on() {
    for all in [false, true] {
        let mut b = Bench::new(if all { "ab-spawn-all" } else { "ab-spawn-one" }).await;
        let ran_on = slow_cli(&mut b);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(StdMutex::new(Some(wait)));
        let (state, run, job) = (b.state.clone(), b.run.clone(), b.job.take().unwrap());
        let work = tokio::spawn(async move {
            lifecycle_with(&state, run, job, move |state, rt, job, thread, ctx, timeout_s, input| {
                let wait = wait.clone();
                async move {
                    if let Some(wait) = wait.lock().unwrap().take() {
                        let (held, is_held) = std::sync::mpsc::channel();
                        std::thread::spawn(move || {
                            let _lock = crate::containment::spawn_lock();
                            held.send(()).unwrap();
                            let _ = wait.recv();
                        });
                        is_held.recv().unwrap();
                    }
                    execute(&state, &rt, &job, &thread, &ctx, timeout_s, &input).await
                }
            })
            .await
        });
        at_the_start(&b).await;
        if all {
            assert!(soon("the answer", stop_session(&b.state, &b.sid)).await.unwrap().stopped);
        } else {
            assert_eq!(b.abort().await.unwrap()["status"], "FAILED");
        }
        drop(go);
        soon("the worker's end", work).await.unwrap();
        assert!(!ran_on.exists(), "all={all}: answered as ended, and the member's CLI ran on to its end");
        assert_eq!(b.thread().await["status"], "FAILED");
    }
}

// Nothing is held: the clicks are spread over the time a start takes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_click_during_the_start_of_an_executor_is_lost() {
    let mut ran_to_the_end = vec![];
    for after_ms in (0..12).map(|n| n * 8) {
        let mut b = Bench::new(&format!("ab-start-{after_ms}")).await;
        let ran_on = slow_cli(&mut b);
        let (state, run, job) = (b.state.clone(), b.run.clone(), b.job.take().unwrap());
        let work = tokio::spawn(async move {
            lifecycle_with(&state, run, job, |state, rt, job, thread, ctx, timeout_s, input| async move {
                execute(&state, &rt, &job, &thread, &ctx, timeout_s, &input).await
            })
            .await
        });
        at_the_start(&b).await;
        tokio::time::sleep(Duration::from_millis(after_ms)).await;
        assert_eq!(b.abort().await.unwrap()["status"], "FAILED");
        soon("the worker's end", work).await.unwrap();
        if ran_on.exists() {
            ran_to_the_end.push(after_ms);
        }
    }
    println!("12 clicks, CLI ran to its end after those at (ms): {ran_to_the_end:?}");
    assert!(ran_to_the_end.is_empty(), "answered as ended, and the CLI ran on: clicks after {ran_to_the_end:?} ms");
}

// ---- what the end of a merge is called ----

/// The merge goes through, and a hook of the project then takes the folder off its branch: `publish`
/// cannot confirm it, the branch says it. The words, and the answer to the click.
async fn merged_and_then_failed(tag: &str, stop: bool) -> (Bench, String, Option<Halted>) {
    let mut b = Bench::new(tag).await;
    let sha = b.deliver().await;
    let hook = b.ws.join(".git").join("hooks").join("post-merge");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\ngit checkout -q --detach\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = if stop { Some(stopping_all(&b).await) } else { None };
    drop(steps);
    let (phase, keep, told) = soon("the merge", work).await.unwrap();
    let halted = match click {
        Some(click) => Some(soon("the answer", click).await.unwrap().unwrap()),
        None => None,
    };
    assert_eq!((phase, keep, b.merged()), ("PUBLISHED", false, true), "{told}");
    assert_eq!(candidate.target_is_at(&sha).await, Some(true));
    assert!(told.contains("已合入目标工作区，但合并之后的步骤没有做完。") && !told.contains("未合入"), "{told}");
    assert!(told.ends_with(&format!("项目现在在另一个分支上 ({})", candidate.candidate_branch)), "{told}");
    assert_eq!(b.ctl.stops.phase(), Phase::Landed);
    assert!(!b.run.lock().await.cancelled && b.stored().await.get("cancelled").is_none());
    (b, told, halted)
}

#[tokio::test]
async fn a_merge_that_went_through_counts_as_merged_whatever_failed_after_it() {
    let (_b, told, _) = merged_and_then_failed("ab-after", false).await;
    assert!(!told.contains("停止"), "{told}");
}

#[tokio::test]
async fn a_stop_during_a_merge_that_only_failed_after_it_came_too_late() {
    let (b, told, halted) = merged_and_then_failed("ab-after-stop", true).await;
    let halted = halted.unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Merged]));
    assert!(told.contains("你点停止的时候，已经合入，来不及中止。"), "{told}");
    assert_eq!(b.abort().await.unwrap_err().code, Some("ALREADY_MERGED"));
}

// Nothing is at work any more: the click was meant for the run whose result has just been posted.
#[tokio::test]
async fn a_stop_right_after_the_merge_says_that_it_came_too_late() {
    let mut b = Bench::new("ab-just-merged").await;
    let sha = b.deliver().await;
    let candidate = b.candidate().await;
    let mut run = b.run.lock().await;
    assert_eq!(merge(&b.state, &mut run, &candidate, &sha, &Default::default()).await.0, "PUBLISHED");
    // As its finish does: stored first, then no longer at work.
    super::super::managed::persist(&b.state, &run, "PUBLISHED", None).await.unwrap();
    b.ctl.reported();
    let click = async || {
        let halted = soon("the answer", stop_session(&b.state, &b.sid)).await.unwrap();
        (halted.stopped, halted.late.into_iter().map(Late::told).collect::<Vec<_>>())
    };
    let too_late = (false, vec!["已经合入，来不及中止。"]);
    assert_eq!(click().await, too_late, "while its finish still holds the run");
    drop(run);
    // The scheduler, which that click has called, looks at the run first; the next test has it in between.
    drop(b.run.lock().await);
    assert_eq!(click().await, (false, vec![]), "the session has gone on to something else");
    let sid = b.sid.clone();
    b.state.db.call(move |conn| super::super::store::set_status(conn, &sid, "COMPLETED", None)).await.unwrap();
    assert_eq!(click().await, too_late);
}

// The scheduler has just been given the run and has not let go of it yet: for the click that looks like a
// finish still at work. It is told of the merge, which is true, and nothing is called stopped.
#[tokio::test]
async fn a_stop_while_the_scheduler_holds_a_merged_run_says_that_it_came_too_late() {
    let mut b = Bench::new("ab-scheduler").await;
    let sha = b.deliver().await;
    let candidate = b.candidate().await;
    let mut run = b.run.lock().await;
    assert_eq!(merge(&b.state, &mut run, &candidate, &sha, &Default::default()).await.0, "PUBLISHED");
    super::super::managed::persist(&b.state, &run, "PUBLISHED", None).await.unwrap();
    b.ctl.reported();
    super::super::dispatch::schedule(&b.state);
    // One thread: the scheduler runs now, up to the lock, and gets it with the drop.
    tokio::task::yield_now().await;
    drop(run);
    assert!(b.run.try_lock().is_err(), "the scheduler should be holding the run by now");
    // The click is carried through without letting any other task run.
    let mut click = std::pin::pin!(tokio::task::unconstrained(stop_session(&b.state, &b.sid)));
    let begun = std::time::Instant::now();
    let halted = std::future::poll_fn(|cx| {
        loop {
            if let std::task::Poll::Ready(halted) = click.as_mut().poll(cx) {
                return std::task::Poll::Ready(halted);
            }
            assert!(begun.elapsed() < Duration::from_secs(60), "no answer to the click");
            std::thread::yield_now();
        }
    })
    .await
    .unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Merged]));
    assert_eq!(b.ctl.stops.phase(), Phase::Landed);
    let stored = b.stored().await;
    assert!(stored["phase"] == "PUBLISHED" && stored.get("cancelled").is_none(), "{stored}");
}

fn hook(b: &Bench, script: &str) {
    let hook = b.ws.join(".git").join("hooks").join("post-merge");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

// The project's hook commits on top of the merge: the branch is not at the result any more, and has it.
#[tokio::test]
async fn a_stop_during_a_merge_whose_hook_commits_again_came_too_late() {
    let mut b = Bench::new("ab-hook").await;
    let sha = b.deliver().await;
    hook(&b, "echo 1 > version.txt; git add version.txt; git commit -q -m version");
    let candidate = b.candidate().await;
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = stopping_all(&b).await;
    drop(steps);
    let (phase, keep, told) = soon("the merge", work).await.unwrap();
    assert!(b.merged() && b.ws.join("version.txt").exists(), "the hook did not run");
    assert_eq!((phase, keep), ("PUBLISHED", false), "{told}");
    assert!(told.contains("你点停止的时候，已经合入，来不及中止。") && told.contains("又有了新的提交"), "{told}");
    assert!(!told.contains("没有做完") && !told.contains("未合入"), "{told}");
    let halted = soon("the answer", click).await.unwrap().unwrap();
    assert_eq!((halted.stopped, halted.late), (false, vec![Late::Merged]));
    assert_eq!(b.abort().await.unwrap_err().code, Some("ALREADY_MERGED"));
}

// The same, and Git then ends in every way there is without an answer: whether the branch has it is not known,
// and that is what is said and stored. Never "stopped", never "not merged".
#[tokio::test]
async fn a_stop_during_a_merge_git_says_nothing_about_is_never_told_as_not_merged() {
    use crate::worktree::answers::staged::{self, ENDS, asked_in, stage};
    for (i, (end, ..)) in ENDS.into_iter().enumerate() {
        // The whole session, one member, or nobody.
        for stop in ["all", "one", "none"] {
            let mut b = Bench::new(&format!("ab-silent-{i}-{stop}")).await;
            let sha = b.deliver().await;
            hook(&b, "echo 1 > version.txt; git add version.txt; git commit -q -m version");
            let _silence = stage(staged::end(end), asked_in(&b.ws, &["rev-list"]));
            let candidate = b.candidate().await;
            let steps = candidate.hold_steps().await;
            let work = merging(&b, &sha).await;
            let click = if stop == "all" { Some(stopping_all(&b).await) } else { None };
            drop(steps);
            let (phase, keep, told) = soon("the merge", work).await.unwrap();
            assert!(b.merged() && b.ws.join("version.txt").exists(), "{end}: the hook did not run");
            assert_eq!((phase, keep), ("REVIEWED", true), "{end}, {stop}: {told}");
            assert!(told.contains("没能确认有没有合入"), "{end}, {stop}: {told}");
            assert!(["未合入", "尚未合入", "没有合入。", "已取消"].iter().all(|w| !told.contains(w)), "{end}, {stop}: {told}");
            if let Some(click) = click {
                let halted = soon("the answer", click).await.unwrap().unwrap();
                assert_eq!((halted.stopped, halted.late), (false, vec![Late::Unsure]), "{end}");
            }
            if stop == "one" {
                let said = b.abort().await.unwrap_err();
                assert_eq!((said.code, said.message.as_str()), (Some("ALREADY_MERGED"), Late::Unsure.told()), "{end}");
            }
            let snapshot = b.run.lock().await.snapshot(phase, None);
            assert!(snapshot.get("cancelled").is_none() && snapshot["mergeLeft"] == true, "{end}, {stop}: {snapshot}");
        }
    }
}

// The merge a run does by itself, cut off in the middle of the files.
#[tokio::test]
async fn a_merge_that_stops_half_way_is_recorded_and_told_as_that() {
    use crate::process::pretend::{End, in_dir, pretend};
    for stop in [false, true] {
        let mut b = Bench::new(&format!("ab-cut-{stop}")).await;
        let sha = b.deliver().await;
        let candidate = b.candidate().await;
        let (here, at) = (in_dir(&b.ws, &["merge", "--ff-only"]), b.ws.join("b.txt"));
        let silence = pretend(End::TimedOut, move |s: &crate::process::Spec| here(s) && std::fs::write(&at, "hel").is_ok());
        let steps = candidate.hold_steps().await;
        let work = merging(&b, &sha).await;
        let click = if stop { Some(stopping_all(&b).await) } else { None };
        drop(steps);
        let (phase, keep, told) = soon("the merge", work).await.unwrap();
        assert_eq!((silence.hits(), keep), (1, true));
        drop(silence);
        assert_eq!(phase, if stop { "INTERRUPTED" } else { "REVIEWED" }, "{told}");
        assert!(told.starts_with(if stop { "本轮已取消，未合入。" } else { "主控验收通过，尚未合入。" }), "{told}");
        for part in ["合入做到一半停下了", "b.txt", "原来的内容都在 git 里", &candidate.candidate_branch] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert_eq!(b.run.lock().await.snapshot(phase, None)["mergeLeft"], true);
        if let Some(click) = click {
            assert!(soon("the answer", click).await.unwrap().unwrap().stopped);
        }
    }
}

// The user looks at the candidate's commit in their folder: their branch does not have it.
#[tokio::test]
async fn a_result_the_user_only_looks_at_is_not_called_merged() {
    let mut b = Bench::new("ab-look").await;
    let sha = b.deliver().await;
    assert!(crate::worktree::git(&b.ws, &["checkout", "-q", "--detach", &sha]).await.ok);
    let candidate = b.candidate().await;
    let (phase, keep, told) = {
        let mut run = b.run.lock().await;
        merge(&b.state, &mut run, &candidate, &sha, &Default::default()).await
    };
    assert_eq!((phase, keep, candidate.target_is_at(&sha).await), ("REVIEWED", true, Some(false)), "{told}");
    assert!(told.contains("尚未合入"), "{told}");
}

// One file is open in another program, so Git breaks off in the middle: the click must not hide why.
#[cfg(windows)]
#[tokio::test]
async fn a_stop_during_a_merge_that_breaks_off_still_says_what_git_said() {
    use std::os::windows::fs::OpenOptionsExt;
    let b = Bench::new("ab-half").await;
    let opened = b.candidate().await;
    let exec = opened.execution_path.clone();
    for name in ["0-new.txt", "a.txt", "z-new.txt"] {
        std::fs::write(exec.join(name), "member\n").unwrap();
    }
    for args in [&["add", "-A"][..], &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "m"][..]] {
        assert!(crate::worktree::git(&exec, args).await.ok);
    }
    let sha = crate::worktree::git(&exec, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();
    let base = super::super::git_run::Base {
        workspace: opened.workspace.to_string_lossy().into_owned(),
        repository: opened.repository.clone(),
        original_branch: opened.original_branch.clone(),
        original_sha: opened.original_head.clone(),
    };
    let candidate = super::super::git_run::RunIntegration::reconnect(&base, &exec, &opened.candidate_branch, &sha).await.unwrap();
    let candidate = Arc::new(candidate);
    b.run.lock().await.integration = Some(candidate.clone());
    let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(b.ws.join("a.txt")).unwrap();
    let steps = candidate.hold_steps().await;
    let work = merging(&b, &sha).await;
    let click = stopping_all(&b).await;
    drop(steps);
    let (phase, _, told) = soon("the merge", work).await.unwrap();
    drop(open);
    assert!(phase == "INTERRUPTED" && told.starts_with("本轮已取消，未合入。"), "{told}");
    assert!(told.contains("a.txt") && told.contains(&candidate.candidate_branch), "what Git said is gone: {told}");
    assert!(soon("the answer", click).await.unwrap().unwrap().stopped);
    assert_eq!(candidate.target_is_at(&sha).await, Some(false));
}

// ---- whom a stop reaches, and what it leaves ----

#[tokio::test]
async fn a_stop_leaves_the_members_of_other_sessions_alone() {
    let b = Bench::new("ab-two").await;
    let registry = b.state.orchestrator.registry();
    let (own, other) = (Arc::new(Runtime::new(&b.tid, &b.sid, "task1")), Arc::new(Runtime::new("t-other", "another-session", "x")));
    registry.add_runtime(own.clone());
    registry.add_runtime(other.clone());
    assert!(stop_session(&b.state, &b.sid).await.unwrap().stopped);
    assert!(own.ended() && b.ctl.stops.stopped());
    assert!(!other.ended() && !*other.abort.borrow(), "a member of another session was stopped too");
}

// Something of the member may still be writing there.
#[tokio::test]
async fn a_task_ended_before_its_exit_is_confirmed_keeps_its_folder() {
    let mut b = Bench::new("ab-unconfirmed").await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let (state, run, job) = (b.state.clone(), b.run.clone(), b.job.take().unwrap());
    let work = tokio::spawn(async move {
        lifecycle_with(&state, run.clone(), job, |_s, _rt, _j, _t, ctx, _x, _p| {
            let (run, tx) = (run.clone(), tx.clone());
            async move {
                let path = ctx.execution_path.clone();
                std::fs::write(path.join("b.txt"), "half\n").unwrap();
                let left = exit_confirm::AbandonedInfo {
                    path: path.to_string_lossy().into_owned(),
                    reason: "执行器退出后仍有进程存活".into(),
                    pids: vec![4242],
                    quarantined: true,
                };
                let _ = tx.send((path, run.lock_owned().await)).await;
                RunOutcome { abandoned: Some(left), ..exited(0) }
            }
        })
        .await
    });
    let (path, held) = soon("the member's exit", rx.recv()).await.unwrap();
    assert_eq!(b.abort().await.unwrap()["status"], "FAILED");
    drop(held);
    soon("the worker's end", work).await.unwrap();
    assert!(path.join("b.txt").exists(), "the folder of a member that may still be at work was removed");
    let thread = b.thread().await;
    assert_eq!((&thread["status"], &thread["receipt"]["quarantine"]["pids"]), (&json!("FAILED"), &json!([4242])), "{thread}");
    assert!(thread["receipt"]["summary"].as_str().unwrap().contains("退出未确认"), "{thread}");
}

// Stored in between by whoever holds the run: the stop is in it already.
#[tokio::test]
async fn what_is_stored_after_a_stop_says_so() {
    let b = Bench::new("ab-snapshot").await;
    assert!(b.run.lock().await.snapshot("RUNNING", None).get("cancelled").is_none());
    assert_eq!(b.ctl.stops.stop(), Phase::Stopped);
    let run = b.run.lock().await;
    assert!(!run.cancelled, "not told yet");
    assert_eq!(run.snapshot("RUNNING", None)["cancelled"], true);
}

#[tokio::test]
async fn a_member_stopped_with_the_whole_session_is_marked_as_ended_by_the_user() {
    let mut b = Bench::new("ab-marked").await;
    b.state.orchestrator.registry().add_runtime(Arc::new(Runtime::new(&b.tid, &b.sid, "task1")));
    assert!(stop_session(&b.state, &b.sid).await.unwrap().stopped);
    let job = b.job.take().unwrap();
    lifecycle_with(&b.state, b.run.clone(), job, |_s, _rt, _j, _t, _c, _x, _p| async move { panic!("a stopped task was started") }).await;
    let thread = b.thread().await;
    assert_eq!((&thread["status"], &thread["reworkReason"]), (&json!("FAILED"), &json!("用户手动终止")), "{thread}");
}

/// Counts into the file of its name as long as it runs.
const COUNTS: &str = "setInterval(()=>require('fs').appendFileSync(process.argv[1],'.'),20)";

fn counted(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

// A pause lasts until the request for this very member to go on: whatever else the kernel does meanwhile, by itself or for
// somebody, it neither runs nor is called running. (That nobody else has a way to: control.rs,
// `only_the_intervene_request_pauses_or_resumes_a_member`.)
#[tokio::test]
async fn nothing_but_the_request_for_it_resumes_a_member() {
    let b = Bench::new("ab-paused").await;
    let state = &b.state;
    let registry = state.orchestrator.registry();
    let files = util::test_dir("ab-paused-counts");
    let start = |tid: &str, sid: &str| {
        let file = files.join(tid);
        let args = vec!["-e".into(), COUNTS.into(), file.to_string_lossy().into_owned()];
        state.pty.create(crate::pty::PtySpec::new(tid, sid, "node", args, std::env::temp_dir())).unwrap();
        file
    };
    registry.add_runtime(Arc::new(Runtime::new(&b.tid, &b.sid, "task1")));
    let paused = start(&b.tid, &b.sid);
    // Another member, of another conversation, that goes on.
    let (other, _) = super::super::member_fixture_tests::stored_thread(state, "ab-other", "RUNNING").await;
    let other_session = get_thread(state, &other).await.unwrap()["sessionId"].as_str().unwrap().to_string();
    registry.add_runtime(Arc::new(Runtime::new(&other, &other_session, "task1")));
    let runs = start(&other, &other_session);
    let further = async |file: &Path, n: u64| {
        let from = counted(file);
        soon("it goes on", async {
            while counted(file) < from + n {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    };
    further(&paused, 1).await;
    further(&runs, 1).await;
    assert_eq!(intervene(state, &b.tid, "pause", None).await.unwrap()["paused"], true);
    further(&runs, 3).await;
    let at = counted(&paused);
    let stands = |what: &str| {
        assert!(state.pty.is_paused(&b.tid), "resumed by: {what}");
        assert_eq!(counted(&paused), at, "it ran after: {what}");
    };

    // The scheduler has more to do in the very same run, and in none.
    b.run.lock().await.tasks.push(json!({"id": "task2", "role": "implement", "title": "task-2", "dependsOn": ["task1"]}));
    b.run.lock().await.states.insert("task2".into(), TaskState::Pending);
    super::super::dispatch::schedule(state);
    further(&runs, 5).await;
    drop(b.run.lock().await);
    stands("schedule");
    for action in ["pause", "resume", "input"] {
        intervene(state, &other, action, Some("继续")).await.unwrap();
        stands(action);
    }
    assert_eq!(intervene(state, &b.tid, "input", Some("恢复后再看")).await.unwrap()["paused"], true);
    stands("a line for it");
    assert_eq!(intervene(state, &b.tid, "pause", None).await.unwrap()["paused"], true);
    stands("a second pause");
    // What is looked at from time to time, and what a start of the kernel puts in order.
    crate::schedule::tick::Runner::default().look(state, crate::schedule::tick::Moment::current(0)).await;
    stands("the scheduled tasks");
    assert_eq!(super::super::worker::next_progress(state, &b.thread().await), None);
    stands("the progress shown");
    for listed in state.agents(None).await.unwrap() {
        assert!(listed["id"].is_string());
    }
    stands("the list of members");
    soon("the other member's end", intervene(state, &other, "abort", None)).await.unwrap();
    stands("the end of another member");
    soon("the other session's end", stop_session(state, &other_session)).await.unwrap();
    stands("another conversation stopped");
    state.db.call(runs::recover).await.unwrap();
    stands("the recovery");
    let ended = Bench::new("ab-paused-ended").await;
    soon("the end of another run", finish(&ended.state, ended.run.clone())).await;
    stands("the end of another run");

    assert_eq!(intervene(state, &b.tid, "resume", None).await.unwrap().get("paused"), None);
    further(&paused, 3).await;
    state.pty.abandon_all(Duration::from_secs(10)).await;
}

// One member's CLI crashed (that alone can be taken up again), and the user ended the task that waited for it.
#[tokio::test]
async fn a_run_with_an_ended_task_is_not_kept_for_a_relay() {
    for ended in [false, true] {
        let b = Bench::new(if ended { "ab-relay-ended" } else { "ab-relay" }).await;
        {
            let mut run = b.run.lock().await;
            run.tasks.push(json!({"id": "task2", "role": "implement", "title": "task-2", "dependsOn": ["task1"]}));
            run.threads.push(("task2".into(), "t-waiting".into()));
            for task in ["task1", "task2"] {
                run.states.insert(task.into(), TaskState::Failed);
            }
            let crashed = json!({"id": "a1", "taskId": "task1", "threadId": b.tid, "receipt": "FAILED",
                "checkpoint": {"kind": "cli-exit", "model": "gpt-5"}});
            run.attempts_mut().push(crashed);
        }
        if ended {
            b.ctl.stops.end_task("task2");
        }
        soon("the run's end", finish(&b.state, b.run.clone())).await;
        let run = b.stored().await;
        let expected = if ended { ("BLOCKED", "TASK_ENDED") } else { ("INTERRUPTED", "WORK_INCOMPLETE") };
        assert_eq!((&run["phase"], &run["blockReason"]), (&json!(expected.0), &json!(expected.1)), "{run}");
    }
}
