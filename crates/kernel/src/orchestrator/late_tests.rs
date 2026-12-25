use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::*;
use crate::orchestrator::managed::{RunCtl, RunRef};

const RUN: &str = "run_late";
const SAID: &str = "主控验收通过，已合入目标工作区。";

struct Fixture {
    data: util::TestDir,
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
        let data = util::test_dir(label);
        let state = crate::orchestrator::exit_confirm::test_state_in(&data, crate::pty::PtyManager::new);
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
        let (tx, abort) = tokio::sync::watch::channel(false);
        let run = Run {
            run_id: RUN.into(),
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
            stops: Default::default(),
        };
        let run: RunRef = Arc::new(Mutex::new(run));
        self.state.orchestrator.registry().insert(run.clone(), |order| RunCtl::new(RUN, &self.session, tx, order)).unwrap();
        run
    }

    async fn keep(&self) -> Option<(Value, bool)> {
        let run = self.at_work();
        let run = run.lock().await;
        keep(&self.state, &run, "PUBLISHED", SAID, ("claude", "主控")).await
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
        };
        let message = repo::message_value(message);
        let run = self.run().await;
        let mut snapshot = run.clone();
        snapshot["phase"] = json!("PUBLISHED");
        snapshot["feedbackId"] = message["id"].clone();
        Record::Run { run_id: RUN.into(), base: run["revision"].as_i64(), snapshot, message: Some(message), threads: vec![] }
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

    /// Waits for the background to have dealt with every file.
    async fn until_no_file(&self) {
        while self.files() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_that_is_stored_on_another_try_goes_on_as_usual() {
    let mut f = Fixture::new("late-now").await;
    let (message, planned) = f.keep().await.unwrap();
    assert_eq!((f.said().await, planned, f.files()), (vec![message["id"].clone()], false, 0));
    assert_eq!(f.told()[0], message, "told and stored are the same message");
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
    put_down(&f.data, &end).unwrap();
    assert_eq!(f.restart().await, (1, 0), "stored, and nothing interrupted");
    let run = f.run().await;
    assert_eq!((&run["phase"], &run["feedbackId"]), (&json!("PUBLISHED"), &id_of(&end)));
    assert_eq!((f.said().await.len(), f.files()), (1, 0));
    // The program ended before the file was removed.
    put_down(&f.data, &end).unwrap();
    assert_eq!(f.restart().await, (1, 0), "known to be stored");
    assert_eq!((f.said().await.len(), f.run().await["revision"].clone()), (1, run["revision"].clone()));
}

#[tokio::test(start_paused = true)]
async fn an_end_never_replaces_anything_newer() {
    // Ended by the user; changed while it is still at work; at the same revision, but not at work.
    for (n, phase) in ["ENDED", "REVIEWING"].into_iter().enumerate() {
        let f = Fixture::new(&format!("late-newer-{n}")).await;
        let mut end = f.end().await;
        put_down(&f.data, &end).unwrap();
        let mut newer = f.run().await;
        newer["phase"] = json!(phase);
        let newer = f.state.db.call(move |conn| runs::save_run(conn, RUN, &newer)).await.unwrap();
        assert_eq!(replay(&f.data, &f.state.db).await.0, 0);
        assert_eq!((f.run().await, f.said().await.len(), f.files()), (newer.clone(), 0, 0), "{phase}");
        let Record::Run { base, .. } = &mut end else { unreachable!() };
        *base = newer["revision"].as_i64();
        put_down(&f.data, &end).unwrap();
        assert_eq!(replay(&f.data, &f.state.db).await.0, usize::from(phase == "REVIEWING"));
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_whose_run_is_gone_is_dropped() {
    let f = Fixture::new("late-gone").await;
    put_down(&f.data, &f.end().await).unwrap();
    f.state.db.call(|conn| Ok(conn.execute("DELETE FROM app_settings WHERE key LIKE 'orchestration_run:%'", [])?)).await.unwrap();
    assert_eq!(f.restart().await, (0, 0));
    assert_eq!((f.run().await, f.said().await.len(), f.files()), (Value::Null, 0, 0));
}

/// Cut off anywhere, a file is skipped: the kernel starts, and the other verdicts are stored.
#[tokio::test(start_paused = true)]
async fn a_file_that_is_not_whole_is_skipped() {
    let f = Fixture::new("late-torn").await;
    let end = f.end().await;
    put_down(&f.data, &end).unwrap();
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
    put_down(&f.data, &f.end().await).unwrap();
    let refuse = "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.app_settings WHEN NEW.key LIKE 'orchestration_run:%' \
                  BEGIN SELECT RAISE(ABORT, 'refused'); END";
    f.state.db.call(move |conn| Ok(conn.execute_batch(refuse)?)).await.unwrap();
    assert_eq!(replay(&f.data, &f.state.db).await.0, 0);
    assert_eq!((f.said().await.len(), f.files()), (0, 1));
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
    while f.said().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(f.run().await["phase"], "PUBLISHED");
}

/// The write lock is taken during the start: the kernel starts, the run is not called interrupted, and
/// its verdict is stored after the first write.
#[tokio::test(start_paused = true)]
async fn a_start_with_the_lock_taken_leaves_the_run_alone_and_stores_its_end_later() {
    let f = Fixture::new("late-start-locked").await;
    let end = f.end().await;
    put_down(&f.data, &end).unwrap();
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
    put_down(&f.data, &f.end().await).unwrap();
    let _writer = f.writer();
    let (stored, waiting, runs_left) = replay(&f.data, &f.state.db).await;
    assert_eq!((stored, waiting.0.len(), f.files(), runs_left), (0, 1, 1, vec![RUN.to_string()]));
}

/// A run without an end is still called interrupted when another one waits.
#[tokio::test(start_paused = true)]
async fn a_start_ends_what_was_put_down_before_it_marks_the_interrupted_runs() {
    let f = Fixture::new("late-order").await;
    let end = f.end().await;
    put_down(&f.data, &end).unwrap();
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
    put_down(&f.data, &f.end().await).unwrap();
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
    assert!(usage(&f.state, row(&f)).await.is_err());
    assert_eq!((f.files(), paid(&f).await), (1, 0));
    let file = fs::read_dir(f.data.join(DIR)).unwrap().next().unwrap().unwrap().path();
    let record = read(&file).unwrap();
    writer.execute_batch("COMMIT").unwrap();
    for _ in 0..2 {
        assert_eq!(f.restart().await.0, 1);
        assert_eq!((f.files(), paid(&f).await), (0, 1));
        // The program ended before the file was removed.
        put_down(&f.data, &record).unwrap();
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
    assert_eq!(store(&f.state, record, job).await.unwrap(), (5000, 1));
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
    assert!(keep_run(&f.state, &run, "RUNNING", Some(delivered)).await.is_err());
    assert_eq!(f.files(), 1);
    writer.execute_batch("COMMIT").unwrap();
    keep_run(&f.state, &run, "REVIEWING", None).await.unwrap();
    let thread = f.state.db.call(|conn| runs::get_thread(conn, "t1")).await.unwrap().unwrap();
    assert_eq!((&thread["receipt"], &thread["status"], f.files()), (&receipt, &json!("DONE"), 0));
}

/// A plan that comes after the user has said something else is dropped; else it is a card, once.
#[tokio::test(start_paused = true)]
async fn a_plan_is_stored_late_unless_the_user_went_on() {
    for went_on in [false, true] {
        let f = Fixture::new(&format!("late-plan-{went_on}")).await;
        let payload = json!({"planId": "p1", "status": "APPROVED", "runId": "r", "planMarkdown": "# p", "proposedTasks": []});
        let mut record = plan(&f.session, ("claude", "主控"), None, "msg_plan", &payload, None);
        let Record::Plan { at, .. } = &mut record else { unreachable!() };
        *at = 1;
        if went_on {
            let session = f.session.clone();
            let said = move |conn: &mut Connection| tables::add_message(conn, &session, ("user", "u"), "USER_TEXT", "other");
            f.state.db.call(said).await.unwrap();
        }
        for _ in 0..2 {
            put_down(&f.data, &record).unwrap();
            assert_eq!(f.restart().await.0, usize::from(!went_on));
        }
        let session = f.session.clone();
        let all = f.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
        let cards: Vec<&Value> = all.iter().filter(|m| m["type"] == "PLAN_APPROVAL_CARD").collect();
        assert_eq!((cards.len(), f.files()), (usize::from(!went_on), 0));
        assert!(cards.iter().all(|c| c["planPayload"]["status"] == "PENDING"), "it does not start by itself");
    }
}
