use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::*;
use crate::orchestrator::managed::{RunCtl, RunRef};

const RUN: &str = "run_late";
/// The reasons logged since the last call for records that were not stored.
fn dropped_for() -> Vec<String> {
    let lines = logging::taken_for_test().into_iter().filter(|l| l["message"] == "晚到的记录没有补记");
    lines.map(|l| l["fields"]["reason"].as_str().unwrap().to_string()).collect()
}

/// A record as a kernel that was killed left it.
fn keep_file(data: &Path, record: &Record) {
    place(data, &file_of(data, record), record).unwrap();
}

const SAID: &str = "主控验收通过，已合入目标工作区。";

#[path = "late_matrix_tests.rs"]
mod matrix;

#[path = "late_replay_tests.rs"]
mod replayed;

#[path = "late_st1a_tests.rs"]
mod st1a;

struct Fixture {
    data: Arc<util::TestDir>,
    state: Shared,
    events: tokio::sync::mpsc::UnboundedReceiver<Value>,
    session: String,
}

fn id_of(end: &Record) -> Value {
    let Record::Run { message: Some(message), .. } = end else { panic!("{end:?}") };
    message["id"].clone()
}

impl Fixture {
    /// A session with a run in review, which works in this process.
    async fn new(label: &str) -> Fixture {
        Fixture::on(Arc::new(util::test_dir(label))).await
    }

    async fn on(data: Arc<util::TestDir>) -> Fixture {
        let state = crate::orchestrator::exit_confirm::test_state_in(&data, crate::pty::PtyManager::new);
        matrix::closed_after(&state);
        let events = state.hub.tap_for_test();
        let workspace = data.to_string_lossy().into_owned();
        let session = state
            .db
            .call(move |conn| {
                // Another writer is noticed at once.
                conn.busy_timeout(Duration::ZERO)?;
                let session = repo::ensure_default_session(conn, &workspace, "claude")?["id"].as_str().unwrap().to_string();
                runs::save_run(conn, RUN, &json!({"sessionId": session, "phase": "REVIEWING", "threadIds": [], "goal": "g"}))?;
                Ok(session)
            })
            .await
            .unwrap();
        Fixture { data, state, events, session }
    }

    /// Another process that has the write lock until its transaction ends.
    fn writer(&self) -> Connection {
        let other = crate::db::open_database(&self.data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        other
    }

    fn at_work(&self) -> RunRef {
        self.working(RUN)
    }

    fn working(&self, id: &str) -> RunRef {
        let (tx, abort) = tokio::sync::watch::channel(false);
        let run = Run {
            run_id: id.into(),
            session_id: self.session.clone(),
            user_goal: "g".into(),
            thread_ids: vec![],
            feedback_emitted: false,
            workspace: String::new(),
            workspace_key: String::new(),
            policy: json!({}),
            supervisor_id: "claude".into(),
            tasks: vec![],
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
        let run: RunRef = Arc::new(Mutex::new(run));
        self.state.orchestrator.registry().insert(run.clone(), |order| RunCtl::new(id, &self.session, tx, order)).unwrap();
        run
    }

    async fn keep(&self) -> Option<(Value, bool)> {
        let run = self.at_work();
        let run = run.lock().await;
        self.answered(keep(&self.state, &run, "PUBLISHED", SAID, ("claude", "主控"))).await
    }

    /// As the end is put down for the next start.
    async fn end(&self) -> Record {
        let message = repo::NewMessage {
            session_id: self.session.clone(),
            sender_id: "claude".into(),
            sender_name: Some("主控".into()),
            kind: "EXECUTION_FEEDBACK",
            content: SAID.into(),
            attachments: vec![],
            skill_used: None,
            source: None,
        };
        let message = repo::message_value(message);
        let run = self.run().await;
        let mut snapshot = run.clone();
        snapshot["phase"] = json!("PUBLISHED");
        snapshot["feedbackId"] = message["id"].clone();
        Record::Run { run_id: RUN.into(), snapshot, message: Some(message), threads: vec![] }
    }

    async fn run(&self) -> Value {
        self.state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap_or(Value::Null)
    }

    /// Ids of the stored messages that say the verdict.
    async fn said(&self) -> Vec<Value> {
        let session = self.session.clone();
        let all = self.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
        all.into_iter().filter(|m| m["content"] == SAID).map(|m| m["id"].clone()).collect()
    }

    /// Messages told to the clients so far.
    fn told(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.events.try_recv().ok()).filter(|e| e["type"] == "MESSAGE_ADDED").map(|e| e["message"].clone()).collect()
    }

    fn files(&self) -> usize {
        fs::read_dir(self.data.join(DIR)).map_or(0, |entries| entries.count())
    }

    /// What the next start does with the runs.
    async fn restart(&self) -> (usize, usize) {
        let replayed = replay(&self.data, &self.state.db).await.0;
        (replayed, self.state.db.call(runs::recover).await.unwrap())
    }

    /// Any other write of this process.
    async fn write(&self) {
        let job = |conn: &mut Connection| {
            Ok(conn.execute("INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES ('x', '1', 1)", [])?)
        };
        self.state.db.call(job).await.unwrap();
    }

    /// Waits for the background to have dealt with every file, without a write of its own.
    async fn until_no_file(&self) {
        self.until("every record is stored", || self.files() == 0).await;
    }

    /// Fails after some minutes of the test's own clock, instead of hanging. The database's thread, which
    /// that clock does not know, gets its turn in every round.
    async fn until(&self, what: &str, done: impl Fn() -> bool) {
        for _ in 0..4000 {
            if done() {
                return;
            }
            self.tick().await;
        }
        panic!("did not happen: {what}");
    }

    /// 50 ms. The test's clock runs on whenever nothing but the database's thread is at work; so that no
    /// time passes without it, that thread first finishes what it was asked for.
    async fn tick(&self) {
        self.state.db.call(|_| Ok(())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    /// The answer of `work`, which has minutes for it as in [`Self::until`]. It has to be work of this
    /// kernel: the rounds wait for no other database thread, and are over in no time beside a slow one.
    async fn answered<T>(&self, work: impl Future<Output = T>) -> T {
        let mut work = std::pin::pin!(work);
        for _ in 0..4000 {
            tokio::select! {
                biased;
                answer = &mut work => return answer,
                () = self.tick() => {}
            }
        }
        panic!("no answer");
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_that_is_stored_on_another_try_goes_on_as_usual() {
    let mut f = Fixture::new("late-now").await;
    let (message, planned) = f.keep().await.unwrap();
    assert_eq!((f.said().await, planned, f.files()), (vec![message["id"].clone()], false, 0));
    assert_eq!(f.told(), Vec::<Value>::new(), "the caller tells it, when the candidate is put away");
    assert_eq!(f.run().await["phase"], "PUBLISHED");
}

#[tokio::test(start_paused = true)]
async fn an_end_that_cannot_be_stored_is_told_put_down_and_stored_after_the_next_write_once() {
    let mut f = Fixture::new("late-later").await;
    let writer = f.writer();
    assert!(f.keep().await.is_none());
    let told = f.told();
    assert_eq!((told.len(), told[0]["content"].as_str()), (1, Some(SAID)), "the user reads the verdict at once, and nothing more");
    assert_eq!((f.files(), f.said().await.len()), (1, 0));

    writer.execute_batch("COMMIT").unwrap();
    f.write().await;
    f.until_no_file().await;
    f.write().await;
    assert_eq!(f.said().await, vec![told[0]["id"].clone()]);
    let run = f.run().await;
    assert_eq!((&run["phase"], &run["feedbackId"], &run["summary"]), (&json!("PUBLISHED"), &told[0]["id"], &json!(SAID)));
}

/// Otherwise the paid work would be done again.
#[tokio::test(start_paused = true)]
async fn a_start_stores_the_end_before_it_looks_for_interrupted_runs() {
    let f = Fixture::new("late-start").await;
    let end = f.end().await;
    keep_file(&f.data, &end);
    assert_eq!(f.restart().await, (1, 0), "stored, and nothing interrupted");
    let run = f.run().await;
    assert_eq!((&run["phase"], &run["feedbackId"]), (&json!("PUBLISHED"), &id_of(&end)));
    assert_eq!((f.said().await.len(), f.files()), (1, 0));
    // The program ended before the file was removed.
    keep_file(&f.data, &end);
    assert_eq!(f.restart().await, (1, 0), "known to be stored");
    assert_eq!((f.said().await.len(), f.run().await["revision"].clone()), (1, run["revision"].clone()));
}

/// Only another end of the run is newer than its end. That the record was written since is not: every step
/// of the run does that. What was stored meanwhile stays.
#[tokio::test(start_paused = true)]
async fn an_end_gives_way_to_another_end_only() {
    for (phase, stored) in [("ENDED", 0), ("REVIEWING", 1)] {
        let f = Fixture::new(&format!("late-newer-{stored}")).await;
        let end = f.end().await;
        keep_file(&f.data, &end);
        let mut newer = f.run().await;
        newer["phase"] = json!(phase);
        newer["endedTasks"] = json!(["t9"]);
        newer["cancelled"] = json!(true);
        let newer = f.state.db.call(move |conn| runs::save_run(conn, RUN, &newer)).await.unwrap();
        logging::taken_for_test();
        assert_eq!(replay(&f.data, &f.state.db).await.0, stored, "{phase}");
        assert_eq!((f.said().await.len(), f.files()), (stored, 0), "{phase}");
        let run = f.run().await;
        assert_eq!((&run["endedTasks"], &run["cancelled"]), (&json!(["t9"]), &json!(true)), "{phase}");
        if stored == 0 {
            assert_eq!(run, newer);
        }
        assert_eq!(dropped_for(), if stored == 0 { vec!["运行已经结束了"] } else { vec![] }, "{phase}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_whose_run_is_gone_is_dropped() {
    let f = Fixture::new("late-gone").await;
    keep_file(&f.data, &f.end().await);
    f.state.db.call(|conn| Ok(conn.execute("DELETE FROM app_settings WHERE key LIKE 'orchestration_run:%'", [])?)).await.unwrap();
    assert_eq!(f.restart().await, (0, 0));
    assert_eq!((f.run().await, f.said().await.len(), f.files()), (Value::Null, 0, 0));
}

/// Cut off anywhere, a file is skipped: the kernel starts, and the other verdicts are stored.
#[tokio::test(start_paused = true)]
async fn a_file_that_is_not_whole_is_skipped() {
    let f = Fixture::new("late-torn").await;
    let end = f.end().await;
    keep_file(&f.data, &end);
    let whole = fs::read(file_of(&f.data, &end)).unwrap();
    let torn = f.data.join(DIR).join("0.json");
    for cut in (0..whole.len()).step_by(7) {
        fs::write(&torn, &whole[..cut]).unwrap();
        assert_eq!(read(&torn), None, "{cut}");
    }
    fs::write(&torn, "{\"kind\":\"run\",\"runId\":\"run_late\",\"base\":1}").unwrap();
    assert_eq!(f.restart().await, (1, 0));
    assert_eq!((f.said().await.len(), f.files()), (1, 1), "only the torn one is left");
}

/// The kernel starts even so, and nothing of it is half stored.
#[tokio::test(start_paused = true)]
async fn an_end_the_database_refuses_is_left_and_stops_nothing() {
    let f = Fixture::new("late-refused").await;
    keep_file(&f.data, &f.end().await);
    let refuse = "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.app_settings WHEN NEW.key LIKE 'orchestration_run:%' \
                  BEGIN SELECT RAISE(ABORT, 'refused'); END";
    f.state.db.call(move |conn| Ok(conn.execute_batch(refuse)?)).await.unwrap();
    let waiting = at_start(&f.data, &f.state.db).await.unwrap();
    assert_eq!((f.said().await.len(), f.files(), waiting.0.len()), (0, 1, 1));
    // It is tried again, also when nothing else is written.
    waiting.go_on(&f.state);
    f.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER refuse")?)).await.unwrap();
    f.until_no_file().await;
    assert_eq!((f.said().await.len(), f.run().await["phase"].clone()), (1, json!("PUBLISHED")));
}

/// A start that cannot mark the interrupted runs says why, in words for the user.
#[tokio::test(start_paused = true)]
async fn a_start_that_finds_the_database_busy_says_so() {
    let f = Fixture::new("late-start-busy").await;
    let _writer = f.writer();
    let error = at_start(&f.data, &f.state.db).await.err().expect("the lock is taken");
    assert_eq!(error.message, "数据库正被别的程序占着，稍后再打开。你的数据没有损坏。");
    assert!(format!("{error:?}").contains("locked"), "the log says what SQLite said");
}

/// The note that a run is stored from a snapshot is never there without the run.
#[tokio::test(start_paused = true)]
async fn a_run_is_stored_with_its_marks_or_not_at_all() {
    let f = Fixture::new("late-whole").await;
    let before = f.run().await;
    let mut next = before.clone();
    next["phase"] = json!("BLOCKED");
    next[STAMP] = json!(["kernel", 7]);
    let snapshot = next.clone();
    let failed = f.state.db.call(move |conn| {
        // The last thing that is written of it.
        conn.execute_batch("CREATE TEMP TRIGGER no BEFORE INSERT ON delivery_events BEGIN SELECT RAISE(ABORT, 'no'); END")?;
        let failed = runs::save_run(conn, RUN, &next).is_err();
        conn.execute_batch("DROP TRIGGER no")?;
        Ok((failed, Marks::read(conn, RUN)?.hold(&snapshot)))
    });
    assert_eq!(failed.await.unwrap(), (true, false), "refused, and not noted as stored");
    assert_eq!(f.run().await, before);
}

/// Neither the database nor the disk takes it: the user is told so, with the verdict's own words.
#[tokio::test(start_paused = true)]
async fn a_verdict_that_can_be_kept_nowhere_is_said_to_be_unsaved() {
    let mut f = Fixture::new("late-nowhere").await;
    fs::write(f.data.join(DIR), "in the way").unwrap();
    let writer = f.writer();
    assert!(f.keep().await.is_none());
    let told = f.told();
    assert_eq!((told.len(), &told[0]["content"]), (2, &json!(SAID)));
    let warning = told[1]["content"].as_str().unwrap();
    assert!(warning.contains("结论没能保存") && warning.ends_with(SAID), "{warning}");
    // It is still in memory, and stored when the lock is free.
    writer.execute_batch("COMMIT").unwrap();
    f.write().await;
    for _ in 0..400 {
        if !f.said().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(f.said().await.len(), 1);
    assert_eq!(f.run().await["phase"], "PUBLISHED");
}

/// The write lock is taken during the start: the kernel starts, the run is not called interrupted, and
/// its verdict is stored after the first write.
#[tokio::test(start_paused = true)]
async fn a_start_with_the_lock_taken_leaves_the_run_alone_and_stores_its_end_later() {
    let f = Fixture::new("late-start-locked").await;
    let end = f.end().await;
    keep_file(&f.data, &end);
    let writer = f.writer();
    let started = at_start(&f.data, &f.state.db).await;
    assert!(started.is_ok(), "the kernel starts: {:?}", started.err());
    let waiting = started.unwrap_or_default();
    assert_eq!((waiting.0.len(), f.files(), f.run().await["phase"].clone()), (1, 1, json!("REVIEWING")));
    writer.execute_batch("COMMIT").unwrap();
    waiting.go_on(&f.state);
    f.write().await;
    f.until_no_file().await;
    assert_eq!((f.run().await["phase"].clone(), f.said().await), (json!("PUBLISHED"), vec![id_of(&end)]));
}

/// What a start does not get to store stays in its file, and its run is named to be left alone.
#[tokio::test(start_paused = true)]
async fn what_a_start_cannot_store_stays_and_is_named() {
    let f = Fixture::new("late-named").await;
    keep_file(&f.data, &f.end().await);
    let _writer = f.writer();
    let (stored, waiting, runs_left) = replay(&f.data, &f.state.db).await;
    assert_eq!((stored, waiting.0.len(), f.files(), runs_left), (0, 1, 1, vec![RUN.to_string()]));
}

/// A run without an end is still called interrupted when another one waits.
#[tokio::test(start_paused = true)]
async fn a_start_ends_what_was_put_down_before_it_marks_the_interrupted_runs() {
    let f = Fixture::new("late-order").await;
    let end = f.end().await;
    keep_file(&f.data, &end);
    let session = f.session.clone();
    let other = json!({"sessionId": session, "phase": "REVIEWING", "threadIds": [], "goal": "g"});
    f.state.db.call(move |conn| runs::save_run(conn, "run_other", &other)).await.unwrap();
    assert!(at_start(&f.data, &f.state.db).await.unwrap().0.is_empty());
    assert_eq!((f.run().await["phase"].clone(), f.said().await), (json!("PUBLISHED"), vec![id_of(&end)]));
    let other = f.state.db.call(|conn| runs::get_run(conn, "run_other")).await.unwrap().unwrap();
    assert!(!["REVIEWING", "PUBLISHED"].contains(&other["phase"].as_str().unwrap()), "{other}");
}

/// Only something outdated is there: that is seen without the write lock, which stays taken.
#[tokio::test(start_paused = true)]
async fn an_outdated_file_goes_while_the_lock_is_taken() {
    let f = Fixture::new("late-outdated-locked").await;
    keep_file(&f.data, &f.end().await);
    let mut newer = f.run().await;
    newer["phase"] = json!("PUBLISHED");
    let newer = f.state.db.call(move |conn| runs::save_run(conn, RUN, &newer)).await.unwrap();
    let _writer = f.writer();
    let started = at_start(&f.data, &f.state.db).await;
    assert!(started.is_ok(), "the kernel starts: {:?}", started.err());
    let waiting = started.unwrap_or_default();
    assert_eq!((waiting.0.len(), f.files(), f.run().await, f.said().await.len()), (0, 0, newer, 0));
}

fn row(f: &Fixture) -> TelemetryRow {
    TelemetryRow {
        session_id: f.session.clone(),
        agent_id: "claude".into(),
        phase: "worker".into(),
        prompt_tokens: 7.0,
        ..Default::default()
    }
}

async fn paid(f: &Fixture) -> i64 {
    f.state.db.call(|conn| Ok(conn.query_row("SELECT count(*) FROM task_token_telemetry", [], |r| r.get(0))?)).await.unwrap()
}

/// The kernel ends while another process has the lock: what was paid for is in a file before the last
/// try, and goes in at the next start, once.
#[tokio::test(start_paused = true)]
async fn an_ending_kernel_puts_down_what_it_cannot_store() {
    let f = Fixture::new("late-ending").await;
    f.state.orchestrator.shut_down();
    let writer = f.writer();
    assert!(f.answered(usage(&f.state, row(&f))).await.is_err());
    assert_eq!((f.files(), paid(&f).await), (1, 0));
    let file = fs::read_dir(f.data.join(DIR)).unwrap().next().unwrap().unwrap().path();
    let record = read(&file).unwrap();
    writer.execute_batch("COMMIT").unwrap();
    for _ in 0..2 {
        assert_eq!(f.restart().await.0, 1);
        assert_eq!((f.files(), paid(&f).await), (0, 1));
        // The program ended before the file was removed.
        keep_file(&f.data, &record);
    }
}

/// The last try of an ending kernel waits five seconds, with the file already there; it goes when the
/// record is stored.
#[tokio::test(start_paused = true)]
async fn an_ending_kernel_has_the_file_before_its_long_last_try() {
    let f = Fixture::new("late-ending-waits").await;
    f.state.db.call(|conn| Ok(conn.busy_timeout(Duration::from_secs(5))?)).await.unwrap();
    f.state.orchestrator.shut_down();
    let record = Record::Usage { id: "tel_1".into(), at: 1, row: row(&f) };
    let dir = f.data.join(DIR);
    let job = move |tx: &Transaction, record: &Record| {
        write(tx, record)?;
        let waits: i64 = tx.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        Ok((waits, fs::read_dir(&dir).map_or(0, |d| d.count())))
    };
    assert_eq!(f.answered(store(&f.state, record, job)).await.unwrap(), (5000, 1));
    assert_eq!((f.files(), paid(&f).await), (0, 1));
}

/// A member's delivery waits in a file; the run's next record goes through and takes it along.
#[tokio::test(start_paused = true)]
async fn a_later_record_of_the_run_takes_an_earlier_one_along() {
    let f = Fixture::new("late-along").await;
    let thread = json!({"id": "t1", "sessionId": f.session, "agentId": "claude", "title": "t", "status": "RUNNING"});
    f.state.db.call(move |conn| runs::create_thread(conn, &thread)).await.unwrap();
    let run = f.at_work();
    let run = run.lock().await;
    let writer = f.writer();
    let receipt = json!({"summary": "done"});
    let delivered = ("t1".to_string(), json!({"receipt": receipt, "status": "DONE"}));
    assert!(f.answered(keep_run(&f.state, &run, "RUNNING", Some(delivered))).await.is_err());
    assert_eq!(f.files(), 1);
    writer.execute_batch("COMMIT").unwrap();
    f.answered(keep_run(&f.state, &run, "REVIEWING", None)).await.unwrap();
    let thread = f.state.db.call(|conn| runs::get_thread(conn, "t1")).await.unwrap().unwrap();
    assert_eq!((&thread["receipt"], &thread["status"], f.files()), (&receipt, &json!("DONE"), 0));
}

/// A plan that comes after the user has said something else is no card any more: its place says so, once,
/// and the log says why. Else it is a card, once.
#[tokio::test(start_paused = true)]
async fn a_plan_is_stored_late_unless_the_user_went_on() {
    for (went_on, placeholder) in [(false, false), (true, false), (true, true)] {
        let f = Fixture::new(&format!("late-plan-{went_on}-{placeholder}")).await;
        let payload = json!({"planId": "p1", "status": "APPROVED", "runId": "r", "planMarkdown": "# p", "proposedTasks": []});
        let session = f.session.clone();
        let waits = move |conn: &mut Connection| tables::add_message(conn, &session, ("claude", "主控"), "SUPERVISOR_PLAN", "正在深度思考");
        let waits = if placeholder { f.state.db.call(waits).await.unwrap()["id"].as_str().map(str::to_string) } else { None };
        let mut record = plan(&f.session, ("claude", "主控"), waits.as_deref(), "msg_plan", &payload, None);
        let Record::Plan { at, .. } = &mut record else { unreachable!() };
        *at = 1;
        if went_on {
            let session = f.session.clone();
            let said = move |conn: &mut Connection| tables::add_message(conn, &session, ("user", "u"), "USER_TEXT", "other");
            f.state.db.call(said).await.unwrap();
        }
        logging::taken_for_test();
        for again in [false, true] {
            keep_file(&f.data, &record);
            assert_eq!(f.restart().await.0, usize::from(!went_on || again));
        }
        assert_eq!(dropped_for(), vec!["用户后来又发了消息"; usize::from(went_on)]);
        let session = f.session.clone();
        let all = f.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
        let cards: Vec<&Value> = all.iter().filter(|m| m["type"] == "PLAN_APPROVAL_CARD").collect();
        assert_eq!((cards.len(), f.files()), (usize::from(!went_on), 0));
        assert!(cards.iter().all(|c| c["planPayload"]["status"] == "PENDING"), "it does not start by itself");
        let void: Vec<&Value> = all.iter().filter(|m| m["content"] == VOID_PLAN).collect();
        assert_eq!(void.len(), usize::from(went_on), "{all:?}");
        assert!(void.iter().all(|m| m["id"] == waits.as_deref().unwrap_or("msg_plan") && !m["planPayload"].is_object()), "{void:?}");
        assert!(!all.iter().any(|m| m["content"] == "正在深度思考"), "still said to be thinking: {all:?}");
    }
}

// ---- the end of a run and the rest of its session ----

const ENDS: [(&str, &str); 5] =
    [("INTERRUPTED", "IDLE"), ("BLOCKED", "IDLE"), ("NEEDS_REWORK", "IDLE"), ("NO_CHANGES", "COMPLETED"), ("PUBLISHED", "COMPLETED")];

impl Fixture {
    /// Another run of the session, begun after the first one.
    async fn newer(&self) -> RunRef {
        let run = json!({"sessionId": self.session, "phase": "RUNNING", "threadIds": [], "goal": "g"});
        self.state.db.call(move |conn| runs::save_run(conn, "run_newer", &run)).await.unwrap();
        self.working("run_newer")
    }

    async fn ends_as(&self, run: &RunRef, phase: &str) -> Option<(Value, bool)> {
        let run = run.lock().await;
        self.state.orchestrator.registry().run(&run.run_id).unwrap().1.set_finalizing(true);
        self.answered(keep(&self.state, &run, phase, SAID, ("claude", "主控"))).await
    }

    fn given_back(&self, id: &str) {
        self.state.orchestrator.registry().run(id).unwrap().1.reported();
    }

    /// `work` asks the database while that is busy, and `meanwhile` comes before it gets its answer.
    async fn overlapped(&self, work: impl Future<Output = ()>, meanwhile: impl FnOnce()) {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        // Asked for in this order, all in the first round.
        let busy = self.state.db.call(move |_| {
            wait.recv().unwrap();
            Ok(())
        });
        let answer = async {
            meanwhile();
            go.send(()).unwrap();
        };
        let (busy, (), ()) = tokio::join!(biased; busy, work, answer);
        busy.unwrap();
    }
}

/// Whoever reads that a run has ended reads that its session does not work any more, and a kernel that is killed
/// before it says so to anybody leaves nothing else.
#[tokio::test(start_paused = true)]
async fn the_end_of_a_run_is_the_rest_of_its_session() {
    for (phase, rests) in ENDS {
        let f = Fixture::new("late-one-step").await;
        f.set_status("EXECUTING").await;
        // Neither without the other.
        let sql = |text: &'static str| f.state.db.call(move |conn| Ok(conn.execute_batch(text)?));
        sql("CREATE TRIGGER t BEFORE UPDATE OF plan_status ON sessions BEGIN SELECT RAISE(ABORT, 'not now'); END").await.unwrap();
        let run = f.at_work();
        assert!(f.ends_as(&run, phase).await.is_none(), "{phase}");
        for tries in ["at once", "and in the background"] {
            let now = (f.run().await["phase"].clone(), f.status().await, f.said().await.len(), f.files());
            assert_eq!(now, (json!("REVIEWING"), json!("EXECUTING"), 0, 1), "{phase}, {tries}");
            for _ in 0..100 {
                f.tick().await;
            }
        }
        sql("DROP TRIGGER t").await.unwrap();
        f.write().await;
        f.until_no_file().await;
        assert_eq!((f.run().await["phase"].clone(), f.status().await), (json!(phase), json!(rests)));

        let f = Fixture::new("late-one-step-killed").await;
        f.set_status("EXECUTING").await;
        f.ends_as(&f.at_work(), phase).await.unwrap();
        assert_eq!((f.run().await["phase"].clone(), f.status().await), (json!(phase), json!(rests)));
        assert_eq!(f.restart().await, (0, 0), "{phase}: a start finds nothing to do");
        assert_eq!(f.status().await, rests);
    }
}

/// The run that was begun first ends last. Its session works until then and not after it, however the two ends overlap.
#[tokio::test(start_paused = true)]
async fn a_session_works_as_long_as_one_of_its_runs() {
    use crate::orchestrator::finish::recompute;
    for between in [false, true] {
        let mut f = Fixture::new("late-two-runs").await;
        f.set_status("EXECUTING").await;
        let (older, newer) = (f.at_work(), f.newer().await);
        f.ends_as(&newer, "BLOCKED").await.unwrap();
        assert_eq!(f.status().await, "EXECUTING", "the older one is at work");
        f.given_back("run_newer");
        if !between {
            recompute(&f.state, &f.session, Some(("run_newer", false))).await;
        }
        assert_eq!(f.status().await, "EXECUTING", "the older one is at work");
        f.ends_as(&older, "BLOCKED").await.unwrap();
        assert_eq!(f.status().await, "IDLE");
        if between {
            // The newer one tells its end before the older one is given back.
            recompute(&f.state, &f.session, Some(("run_newer", false))).await;
            assert_eq!(f.status().await, "IDLE", "the older one has ended");
        }
        f.given_back(RUN);
        recompute(&f.state, &f.session, Some((RUN, false))).await;
        assert_eq!(f.status().await, "IDLE", "between: {between}");
        // Nor does the older one say of an idle session that it is completed.
        recompute(&f.state, &f.session, Some((RUN, true))).await;
        assert_eq!(f.status().await, "IDLE", "between: {between}");
        let told = std::iter::from_fn(|| f.events.try_recv().ok()).filter(|e| e["type"] == "SESSION_UPDATED");
        assert_eq!(told.last().unwrap()["session"]["planStatus"], "IDLE", "between: {between}: the page is told");
    }
}

/// The candidate is put away after the end was stored, which takes a while: what the session was asked for
/// meanwhile stays.
#[tokio::test(start_paused = true)]
async fn what_a_session_is_asked_after_the_end_of_its_run_stays() {
    use crate::orchestrator::finish::recompute;
    for (phase, rests) in ENDS {
        for (asked, stays) in [
            ("PLANNING", "PLANNING"),
            ("AWAITING_PLAN_APPROVAL", "AWAITING_PLAN_APPROVAL"),
            ("AWAITING_TURN_START", "AWAITING_TURN_START"),
            (rests, rests),
        ] {
            let f = Fixture::new("late-asked-again").await;
            f.set_status("EXECUTING").await;
            f.ends_as(&f.at_work(), phase).await.unwrap();
            f.given_back(RUN);
            f.set_status(asked).await;
            recompute(&f.state, &f.session, Some((RUN, rests == "COMPLETED"))).await;
            assert_eq!(f.status().await, stays, "{phase}");
        }
    }
}

/// The projects are listed by what was touched last: the end of a run is that, putting its candidate away is not.
#[tokio::test(start_paused = true)]
async fn putting_the_candidate_away_does_not_touch_the_session() {
    use crate::orchestrator::finish::recompute;
    for (phase, rests) in ENDS {
        let mut f = Fixture::new("late-touched").await;
        f.set_status("EXECUTING").await;
        f.ends_as(&f.at_work(), phase).await.unwrap();
        f.given_back(RUN);
        // The end was long ago.
        f.state.db.call(|conn| Ok(conn.execute("UPDATE sessions SET updated_at = 7", [])?)).await.unwrap();
        recompute(&f.state, &f.session, Some((RUN, rests == "COMPLETED"))).await;
        let session = f.session.clone();
        let stored = f.state.db.call(move |conn| repo::get_session(conn, &session)).await.unwrap().unwrap();
        assert_eq!((&stored["planStatus"], &stored["updatedAt"]), (&json!(rests), &json!(7)), "{phase}");
        let told = std::iter::from_fn(|| f.events.try_recv().ok()).filter(|e| e["type"] == "SESSION_UPDATED");
        assert_eq!(told.last().map(|e| e["session"].clone()), Some(stored), "{phase}: the page is told");
    }
}

/// Another run ends while somebody waits for the database to say that the session works, or does not.
#[tokio::test(start_paused = true)]
async fn who_works_is_asked_when_it_is_stored() {
    use crate::orchestrator::{dispatch, finish};
    let f = Fixture::new("late-who-works").await;
    let (_older, _newer) = (f.at_work(), f.newer().await);
    f.given_back("run_newer");
    f.set_status("IDLE").await;
    f.overlapped(finish::recompute(&f.state, &f.session, Some(("run_newer", false))), || f.given_back(RUN)).await;
    assert_eq!(f.status().await, "IDLE", "nobody works any more");

    for (resumed, over) in [None, Some(false), Some(true)].into_iter().flat_map(|r| [(r, true), (r, false)]) {
        let f = Fixture::new("late-who-works-unstarted").await;
        let _other = f.at_work();
        let asked = json!({"sessionId": f.session, "phase": "PREPARING", "threadIds": [], "goal": "g"});
        f.state.db.call(move |conn| runs::save_run(conn, "run_asked", &asked)).await.unwrap();
        f.set_status("EXECUTING").await;
        let unstarted = async {
            match resumed {
                None => dispatch::left_unstarted(&f.state, &f.session, "run_asked", "x").await,
                Some(resumed) => dispatch::not_started(&f.state, &f.session, "run_asked", resumed).await,
            };
        };
        f.overlapped(unstarted, || {
            if over {
                f.given_back(RUN)
            }
        })
        .await;
        assert_eq!(f.status().await, if over { "IDLE" } else { "EXECUTING" }, "resumed: {resumed:?}, the other run is over: {over}");
    }
}

/// A planning is stopped beside a run that is merged after all: the session is where the run left it, whichever of the
/// two is over first. Another planning goes on being one.
#[tokio::test(start_paused = true)]
async fn a_planning_beside_a_run_leaves_the_session_where_the_run_does() {
    use crate::orchestrator::finish::recompute;
    use crate::orchestrator::planning::UnderWay;
    for (phase, rests) in ENDS {
        for run_first in [false, true] {
            let what = format!("{phase}, the run first: {run_first}");
            let f = Fixture::new("late-planning").await;
            f.set_status("EXECUTING").await;
            let run = f.at_work();
            let (planning, another) = (UnderWay::begin(&f.state, &f.session), UnderWay::begin(&f.state, &f.session));
            f.set_status("PLANNING").await;
            f.answered(another.over()).await;
            assert_eq!(f.status().await, "PLANNING", "{what}");
            let end = async || {
                f.ends_as(&run, phase).await.unwrap();
                f.given_back(RUN);
                recompute(&f.state, &f.session, Some((RUN, rests == "COMPLETED"))).await;
            };
            if run_first {
                end().await;
                assert_eq!(f.status().await, "PLANNING", "{what}");
                f.answered(planning.over()).await;
            } else {
                f.answered(planning.over()).await;
                assert_eq!(f.status().await, "EXECUTING", "{what}");
                end().await;
            }
            assert_eq!(f.status().await, rests, "{what}");
        }
    }
}

/// The next start stores the answer the last one put down, beside a due sentence that waits for the user.
#[tokio::test(start_paused = true)]
async fn a_start_with_an_answer_put_down_leaves_the_due_sentence_waiting() {
    let f = Fixture::new("late-held").await;
    let sid = f.session.clone();
    let set_up = f.state.db.call(move |conn| {
        let mut answer = repo::message_value(tables::text_message(&sid, ("claude", "主控"), "EXECUTION_FEEDBACK", ""));
        answer["id"] = json!("msg_answer");
        repo::insert_message(conn, &answer)?;
        let card = tables::add_message(conn, &sid, ("codex", "小码"), "PLAN_APPROVAL_CARD", "")?;
        let plan = json!({ "planId": "h", "status": "PENDING", "proposedTasks": [], "heldTurn": { "supervisorId": "codex" } });
        let patch = tables::MessagePatch { plan_payload: Some(plan), ..Default::default() };
        tables::update_message(conn, card["id"].as_str().unwrap(), patch)?;
        tables::set_status(conn, &sid, "PLANNING", None)?;
        Ok(())
    });
    set_up.await.unwrap();
    let record = Record::Answer { message_id: "msg_answer".into(), content: "迟到".into(), at: util::now_ms() };
    put_down(&f.data, record).1.unwrap();
    at_start(&f.data, &f.state.db).await.unwrap();
    assert_eq!(f.status().await, "AWAITING_TURN_START");
}
