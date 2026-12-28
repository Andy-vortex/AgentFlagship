//! Everything `late` keeps, against everything that can happen while another process has the write lock.
//! Whatever happens, what was paid for is in the database exactly once in the end, and nothing is dropped.
//!
//! The lock is a real one, held by a second connection from before the result is there until the test lets
//! go of it; seconds are those of the test's own clock. A kernel is a runtime and a state of its own on the
//! same folder: when it is killed, its tasks go with the runtime.

use std::pin::Pin;
use std::task::Poll;

use super::*;
use crate::orchestrator::control::stop_session;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    End,
    Delivery,
    Evidence,
    Plan,
    Answer,
    Usage,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    /// The caller is dropped, as by a `select!` or a time limit.
    Cancelled,
    /// The kernel ends in its own time.
    ShutDown,
    /// The user stops everything.
    Stopped,
    /// Nothing; the lock is let go after so many seconds, and nobody writes anything after that.
    Held(u64),
    /// The kernel is killed, and the lock is free when the next one starts.
    Killed,
    /// The same, and the lock is still taken then.
    KilledAndHeld,
}

const ALL: [Meanwhile; 8] = [
    Meanwhile::Cancelled,
    Meanwhile::ShutDown,
    Meanwhile::Stopped,
    Meanwhile::Held(3),
    Meanwhile::Held(30),
    Meanwhile::Held(45),
    Meanwhile::Killed,
    Meanwhile::KilledAndHeld,
];

const ANSWER: &str = "答案在这里。";

/// Runs one kernel from its start to its end, with a name of its own as every process has.
pub fn kernel<T>(work: impl Future<Output = T>) -> T {
    PLAYED.with(|p| *p.borrow_mut() = Some(util::uuid_prefix(12)));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    LEFT.with(|l| *l.borrow_mut() = Some(vec![]));
    let done = runtime.block_on(work);
    // Its tasks go first, as when it is killed; then its database is let go of before anybody opens it
    // again: a process that ended has no lock any more.
    drop(runtime);
    for state in LEFT.with(|l| l.borrow_mut().take()).unwrap() {
        state.db.close();
    }
    done
}

thread_local! {
    /// The states opened by the kernel that runs on this thread.
    static LEFT: std::cell::RefCell<Option<Vec<Shared>>> = const { std::cell::RefCell::new(None) };
}

pub fn closed_after(state: &Shared) {
    LEFT.with(|l| l.borrow_mut().iter_mut().for_each(|all| all.push(state.clone())));
}

pub fn receipt() -> Value {
    json!({"status": "PASSED", "summary": "done", "durationMs": 1200})
}

/// The result is there: what the callers of `late` do with it.
pub fn pay<'a>(state: &'a Shared, session: &'a str, run: &'a RunRef, kind: Kind) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
    let row = TelemetryRow { session_id: session.into(), agent_id: "claude".into(), phase: "worker".into(), ..Default::default() };
    Box::pin(async move {
        match kind {
            Kind::End => {
                let run = run.lock().await;
                keep(state, &run, "BLOCKED", SAID, ("claude", "主控")).await;
            }
            Kind::Delivery => {
                let run = run.lock().await;
                let patch = json!({"receipt": receipt(), "status": "DONE", "progress": 100, "attempt": 1});
                let _ = keep_run(state, &run, "RUNNING", Some(("t1".into(), patch))).await;
            }
            Kind::Evidence => {
                let mut run = run.lock().await;
                run.evidence.insert("review".into(), json!({"sha": "abc", "passed": true}));
                let _ = keep_run(state, &run, "REVIEWING", None).await;
            }
            Kind::Plan => {
                let payload = json!({"planId": "p1", "planMarkdown": "# p", "proposedTasks": []});
                let record = plan(session, ("claude", "主控"), None, "msg_plan", &payload, None);
                let _ = store(state, record, |tx, record| put(tx, record).map(|_| ())).await;
            }
            Kind::Answer => {
                let record = Record::Answer { message_id: "msg_answer".into(), content: ANSWER.into(), at: util::now_ms() };
                let _ = store(state, record, |tx, record| put(tx, record).map(|_| ())).await;
            }
            Kind::Usage => {
                let _ = usage(state, row).await;
            }
        }
    })
}

impl Fixture {
    /// The same folder and session in another kernel.
    pub async fn again(data: Arc<util::TestDir>, session: String) -> Fixture {
        let state = crate::orchestrator::exit_confirm::test_state_in(&data, crate::pty::PtyManager::new);
        state.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
        closed_after(&state);
        let events = state.hub.tap_for_test();
        Fixture { data, state, events, session }
    }

    /// What is there before anything is paid for. Without a run at work, for what belongs to none: a start
    /// has to mark such a run, and does not get through that while the lock is taken.
    pub async fn prepare_without_run(&self) {
        self.prepare().await;
        let mut run = self.run().await;
        run["phase"] = json!("BLOCKED");
        self.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    }

    pub async fn prepare(&self) {
        let session = self.session.clone();
        let rows = move |conn: &mut Connection| {
            let thread = json!({"id": "t1", "sessionId": session, "agentId": "claude", "title": "t", "status": "RUNNING"});
            runs::create_thread(conn, &thread)?;
            let mut waits = repo::message_value(tables::text_message(&session, ("claude", "主控"), "EXECUTION_FEEDBACK", ""));
            waits["id"] = json!("msg_answer");
            repo::insert_message(conn, &waits)?;
            Ok(())
        };
        self.state.db.call(rows).await.unwrap();
    }

    /// [`pay`] in this kernel.
    fn pay<'a>(&'a self, run: &'a RunRef, kind: Kind) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        pay(&self.state, &self.session, run, kind)
    }

    /// How often it is in the database.
    async fn count(&self, kind: Kind) -> usize {
        let session = self.session.clone();
        let messages = self.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
        match kind {
            Kind::End => self.said().await.len(),
            Kind::Delivery => {
                let thread = self.state.db.call(|conn| runs::get_thread(conn, "t1")).await.unwrap().unwrap();
                usize::from(thread["receipt"] == receipt() && thread["status"] == "DONE")
            }
            Kind::Evidence => usize::from(self.run().await["review"]["sha"] == "abc"),
            Kind::Plan => messages.iter().filter(|m| m["planPayload"]["planId"] == "p1").count(),
            Kind::Answer => messages.iter().filter(|m| m["content"] == ANSWER).count(),
            Kind::Usage => paid(self).await as usize,
        }
    }
}

fn case(kind: Kind, meanwhile: Meanwhile) {
    let what = format!("{kind:?}, {meanwhile:?}");
    let data = Arc::new(util::test_dir(&format!("late-m-{kind:?}")));
    logging::taken_for_test();
    let folder = data.clone();
    let (session, writer) = kernel(async {
        let f = Fixture::on(folder).await;
        match kind {
            Kind::End | Kind::Delivery | Kind::Evidence => f.prepare().await,
            Kind::Plan | Kind::Answer | Kind::Usage => f.prepare_without_run().await,
        }
        let run = f.at_work();
        // As in its end: no scheduler takes it up.
        run.lock().await.finalizing = true;
        let writer = f.writer();
        let mut paying = f.pay(&run, kind);
        let waits = std::future::poll_fn(|cx| Poll::Ready(paying.as_mut().poll(cx).is_pending())).await;
        assert!(waits, "{what}: the lock was not taken");
        // Before the first wait, whatever becomes of it.
        assert_eq!((f.files(), f.count(kind).await), (1, 0), "{what}: not put down first");
        let mut writer = Some(writer);
        let let_go = |writer: &mut Option<Connection>| writer.take().unwrap().execute_batch("COMMIT").unwrap();
        match meanwhile {
            Meanwhile::Cancelled => {
                drop(paying);
                let_go(&mut writer);
                f.until_no_file().await;
            }
            Meanwhile::ShutDown => {
                f.state.orchestrator.shut_down();
                f.answered(paying).await;
                let_go(&mut writer);
            }
            Meanwhile::Stopped => {
                let _ = f.answered(async { tokio::join!(paying, stop_session(&f.state, &f.session)) }).await;
                let_go(&mut writer);
                f.until_no_file().await;
            }
            Meanwhile::Held(seconds) => {
                let held = async {
                    for _ in 0..seconds * 20 {
                        f.tick().await;
                    }
                    assert_eq!((f.files(), f.count(kind).await), (1, 0), "{what}: the lock was not held");
                    let_go(&mut writer);
                };
                f.answered(async { tokio::join!(paying, held) }).await;
                let free = tokio::time::Instant::now();
                f.until_no_file().await;
                assert!(free.elapsed() <= LONGEST_PAUSE + PAUSE, "{what}: stored only after {:?}", free.elapsed());
            }
            Meanwhile::Killed => {
                drop(paying);
                let_go(&mut writer);
            }
            Meanwhile::KilledAndHeld => drop(paying),
        }
        if !matches!(meanwhile, Meanwhile::ShutDown | Meanwhile::Killed | Meanwhile::KilledAndHeld) {
            assert_eq!((f.files(), f.count(kind).await), (0, 1), "{what}");
        }
        (f.session.clone(), writer)
    });
    // The next start, and one more.
    for start in [1, 2] {
        kernel(async {
            let f = Fixture::again(data.clone(), session.clone()).await;
            let waiting = at_start(&f.data, &f.state.db).await.unwrap_or_else(|e| panic!("{what}: no start: {}", e.message));
            if let Some(writer) = writer.as_ref().filter(|_| start == 1) {
                assert_eq!((f.files(), f.count(kind).await), (1, 0), "{what}: the lock was not taken at the start");
                waiting.go_on(&f.state);
                writer.execute_batch("COMMIT").unwrap();
                f.until_no_file().await;
            }
            assert_eq!((f.files(), f.count(kind).await), (0, 1), "{what}: start {start}");
            // Nothing works any more, and nothing says that it does.
            let phase = f.run().await["phase"].as_str().unwrap().to_string();
            assert!(["BLOCKED", "INTERRUPTED"].contains(&phase.as_str()), "{what}: {phase}");
        });
    }
    assert_eq!(dropped_for(), Vec::<String>::new(), "{what}");
}

fn every_case(kind: Kind) {
    ALL.into_iter().for_each(|meanwhile| case(kind, meanwhile));
}

#[test]
fn the_end_of_a_run_is_stored_exactly_once() {
    every_case(Kind::End);
}

#[test]
fn a_delivery_is_stored_exactly_once() {
    every_case(Kind::Delivery);
}

#[test]
fn the_evidence_of_a_review_is_stored_exactly_once() {
    every_case(Kind::Evidence);
}

#[test]
fn a_plan_is_stored_exactly_once() {
    every_case(Kind::Plan);
}

#[test]
fn an_answer_is_stored_exactly_once() {
    every_case(Kind::Answer);
}

#[test]
fn usage_is_stored_exactly_once() {
    every_case(Kind::Usage);
}

/// The run went on, and its later snapshots are stored, before its delivery and its review are: the
/// delivery goes onto its thread, and nothing newer goes back. Also when the run has ended by then.
#[test]
fn what_the_run_stored_since_is_neither_a_reason_to_drop_a_result_nor_overwritten() {
    for ended in [false, true] {
        kernel(async {
            let f = Fixture::new(&format!("late-since-{ended}")).await;
            f.prepare().await;
            let run = f.at_work();
            let mut run = run.lock().await;
            run.finalizing = true;
            run.evidence.insert("attempts".into(), json!([{"id": "a1", "after": "sha1"}]));
            let writer = f.writer();
            let patch = json!({"receipt": receipt(), "status": "DONE", "attempt": 1});
            assert!(f.answered(keep_run(&f.state, &run, "RUNNING", Some(("t1".into(), patch)))).await.is_err());
            logging::taken_for_test();
            writer.execute_batch("COMMIT").unwrap();
            // In one step, as far as the waiting record is concerned.
            run.evidence.insert("attempts".into(), json!([{"id": "a1", "after": "sha1", "rework": "direct"}]));
            let mut newer = run.snapshot(if ended { "BLOCKED" } else { "REVIEWING" }, Some("newer"));
            newer["feedbackId"] = json!("another");
            let newer = f.state.db.call(move |conn| runs::save_run(conn, RUN, &newer)).await.unwrap();
            f.until_no_file().await;
            assert_eq!((f.count(Kind::Delivery).await, f.run().await, dropped_for()), (1, newer, vec![]), "ended: {ended}");
        });
    }
}

/// Another program than the run ended it (a start that found it interrupted, the user): it stays ended, and
/// what was paid for is added to it.
#[test]
fn a_run_that_was_ended_by_others_still_gets_what_was_paid_for() {
    kernel(async {
        let f = Fixture::new("late-ended").await;
        f.prepare().await;
        let run = f.at_work();
        let mut run = run.lock().await;
        run.finalizing = true;
        run.evidence.insert("review".into(), json!({"sha": "abc", "passed": true}));
        run.evidence.insert("blockReason".into(), json!("NOT_PAID_FOR"));
        let patch = json!({"receipt": receipt(), "status": "DONE", "attempt": 1});
        let writer = f.writer();
        assert!(f.answered(keep_run(&f.state, &run, "REVIEWING", Some(("t1".into(), patch)))).await.is_err());
        writer.execute_batch("COMMIT").unwrap();
        f.state.db.call(runs::recover).await.unwrap();
        f.until_no_file().await;
        let stored = f.run().await;
        assert_eq!((&stored["phase"], &stored["review"]["sha"]), (&json!("INTERRUPTED"), &json!("abc")), "{stored}");
        assert!(stored["blockReason"].is_null(), "{stored}");
        assert_eq!(f.count(Kind::Delivery).await, 1);
    });
}

/// The task was done anew since: its newer attempt stays, and the log says what became of the older one.
#[test]
fn a_delivery_gives_way_to_a_later_attempt_only() {
    kernel(async {
        let f = Fixture::new("late-attempt").await;
        f.prepare().await;
        let snapshot = f.run().await;
        let threads = vec![("t1".to_string(), json!({"receipt": receipt(), "status": "DONE", "attempt": 1}))];
        let record = Record::Run { run_id: RUN.into(), snapshot, message: None, threads };
        let again = json!({"status": "PENDING", "attempt": 2});
        f.state.db.call(move |conn| runs::update_thread(conn, "t1", &again)).await.unwrap();
        logging::taken_for_test();
        let done = f.state.db.call(move |conn| put(conn, &record)).await.unwrap();
        assert_eq!(done.dropped, Some("这个任务后来又重新做了"));
        let thread = f.state.db.call(|conn| runs::get_thread(conn, "t1")).await.unwrap().unwrap();
        assert_eq!((&thread["status"], &thread["attempt"], thread["receipt"].is_object()), (&json!("PENDING"), &json!(2), false));
    });
}
