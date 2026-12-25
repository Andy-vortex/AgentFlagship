use std::sync::Arc;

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
    async fn end(&self) -> End {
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
        End { run_id: RUN.into(), base: run["revision"].as_i64().unwrap(), snapshot, message }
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
        let replayed = replay(&self.data, &self.state.db).await.unwrap();
        (replayed, self.state.db.call(runs::recover).await.unwrap())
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
async fn an_end_that_cannot_be_stored_is_told_put_down_and_stored_later_once() {
    let mut f = Fixture::new("late-later").await;
    let writer = f.writer();
    assert!(f.keep().await.is_none());
    let told = f.told();
    assert_eq!((told.len(), told[0]["content"].as_str()), (1, Some(SAID)), "the user reads the verdict at once, and nothing more");
    assert_eq!((f.files(), f.said().await.len()), (1, 0));
    let end = read(&file_of(&f.data, RUN)).unwrap();
    assert_eq!(end.message, told[0]);
    assert!(!stored_later(&f.state, &end).await, "still locked");

    writer.execute_batch("COMMIT").unwrap();
    for _ in 0..2 {
        assert!(stored_later(&f.state, &end).await);
        assert_eq!((f.said().await, f.files()), (vec![told[0]["id"].clone()], 0));
    }
    let run = f.run().await;
    assert_eq!((&run["phase"], &run["feedbackId"], &run["summary"]), (&json!("PUBLISHED"), &told[0]["id"], &json!(SAID)));
}

/// Otherwise the paid work would be done again.
#[tokio::test]
async fn a_start_stores_the_end_before_it_looks_for_interrupted_runs() {
    let f = Fixture::new("late-start").await;
    let end = f.end().await;
    put_down(&f.data, &end).unwrap();
    assert_eq!(f.restart().await, (1, 0), "stored, and nothing interrupted");
    let run = f.run().await;
    assert_eq!((&run["phase"], &run["feedbackId"]), (&json!("PUBLISHED"), &end.message["id"]));
    assert_eq!((f.said().await.len(), f.files()), (1, 0));
    // The program ended before the file was removed.
    put_down(&f.data, &end).unwrap();
    assert_eq!(f.restart().await, (1, 0), "known to be stored");
    assert_eq!((f.said().await.len(), f.run().await["revision"].clone()), (1, run["revision"].clone()));
}

#[tokio::test]
async fn an_end_never_replaces_anything_newer() {
    // Ended by the user; changed while it is still at work; at the same revision, but not at work.
    for (n, phase) in ["ENDED", "REVIEWING"].into_iter().enumerate() {
        let f = Fixture::new(&format!("late-newer-{n}")).await;
        let mut end = f.end().await;
        put_down(&f.data, &end).unwrap();
        let mut newer = f.run().await;
        newer["phase"] = json!(phase);
        let newer = f.state.db.call(move |conn| runs::save_run(conn, RUN, &newer)).await.unwrap();
        assert_eq!(replay(&f.data, &f.state.db).await.unwrap(), 0);
        assert_eq!((f.run().await, f.said().await.len(), f.files()), (newer.clone(), 0, 0), "{phase}");
        end.base = newer["revision"].as_i64().unwrap();
        put_down(&f.data, &end).unwrap();
        assert_eq!(replay(&f.data, &f.state.db).await.unwrap(), usize::from(phase == "REVIEWING"));
    }
}

#[tokio::test]
async fn an_end_whose_run_is_gone_is_dropped() {
    let f = Fixture::new("late-gone").await;
    put_down(&f.data, &f.end().await).unwrap();
    f.state.db.call(|conn| Ok(conn.execute("DELETE FROM app_settings WHERE key LIKE 'orchestration_run:%'", [])?)).await.unwrap();
    assert_eq!(f.restart().await, (0, 0));
    assert_eq!((f.run().await, f.said().await.len(), f.files()), (Value::Null, 0, 0));
}

/// Cut off anywhere, a file is skipped: the kernel starts, and the other verdicts are stored.
#[tokio::test]
async fn a_file_that_is_not_whole_is_skipped() {
    let f = Fixture::new("late-torn").await;
    let end = f.end().await;
    put_down(&f.data, &end).unwrap();
    let whole = fs::read(file_of(&f.data, RUN)).unwrap();
    let torn = f.data.join(DIR).join("0.json");
    for cut in (0..whole.len()).step_by(7) {
        fs::write(&torn, &whole[..cut]).unwrap();
        assert_eq!(read(&torn), None, "{cut}");
    }
    fs::write(&torn, "{\"runId\":\"run_late\",\"base\":1}").unwrap();
    assert_eq!(f.restart().await, (1, 0));
    assert_eq!((f.said().await.len(), f.files()), (1, 1), "only the torn one is left");
}

/// The kernel starts even so, and nothing of it is half stored.
#[tokio::test]
async fn an_end_the_database_refuses_is_left_and_stops_nothing() {
    let f = Fixture::new("late-refused").await;
    put_down(&f.data, &f.end().await).unwrap();
    let refuse = "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.app_settings WHEN NEW.key LIKE 'orchestration_run:%' \
                  BEGIN SELECT RAISE(ABORT, 'refused'); END";
    f.state.db.call(move |conn| Ok(conn.execute_batch(refuse)?)).await.unwrap();
    assert_eq!(replay(&f.data, &f.state.db).await.unwrap(), 0);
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
    while f.said().await.is_empty() {
        tokio::time::sleep(PAUSES[3]).await;
    }
    assert_eq!(f.run().await["phase"], "PUBLISHED");
}
