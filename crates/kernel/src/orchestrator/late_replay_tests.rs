//! A file of `late` may stay for ever: whatever the run did since, and whichever kernel reads it, reading it
//! again changes nothing in the database. And what was never stored only ever adds to a run that has gone on.

use super::matrix::{Kind, kernel, pay, receipt};
use super::*;
use crate::orchestrator::stopping;

/// Everything the database holds of sessions, as text.
type Facts = BTreeMap<&'static str, Vec<String>>;

/// The run at work, and what a test has seen of it.
struct Played {
    f: Fixture,
    run: RunRef,
    attempt: i64,
    /// Every file there ever was.
    files: Vec<Vec<u8>>,
}

fn dump(conn: &mut Connection) -> ApiResult<Facts> {
    let mut facts = Facts::new();
    for table in ["app_settings", "sessions", "messages", "thread_nodes", "delivery_events", "task_token_telemetry"] {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
        let columns = stmt.column_count();
        let row = |r: &rusqlite::Row| (0..columns).map(|n| r.get::<_, rusqlite::types::Value>(n)).collect::<Result<Vec<_>, _>>();
        let rows = stmt.query_map([], row)?.map(|r| r.map(|r| format!("{r:?}"))).collect::<Result<_, _>>()?;
        facts.insert(table, rows);
    }
    Ok(facts)
}

impl Fixture {
    async fn facts(&self) -> Facts {
        self.state.db.call(dump).await.unwrap()
    }

    async fn thread(&self) -> Value {
        self.state.db.call(|conn| runs::get_thread(conn, "t1")).await.unwrap().unwrap()
    }

    /// Puts `files` there under names of their own, as several of one run cannot have the same.
    fn put_back(&self, files: &[Vec<u8>]) {
        fs::create_dir_all(self.data.join(DIR)).unwrap();
        for (n, bytes) in files.iter().enumerate() {
            fs::write(self.data.join(DIR).join(format!("{n:032}.json")), bytes).unwrap();
        }
    }

    /// Another kernel reads `files`, twice: nothing changes, and they are gone.
    async fn nothing_new(&self, files: &[Vec<u8>], what: &str) {
        let before = self.facts().await;
        for time in 1..=2 {
            self.put_back(files);
            replay(&self.data, &self.state.db).await;
            let after = self.facts().await;
            for (table, rows) in &before {
                assert_eq!(rows, &after[table], "{what}: {table}, read {time} times");
            }
            assert_eq!(self.files(), 0, "{what}");
        }
    }
}

impl Played {
    async fn new(f: Fixture) -> Played {
        f.prepare().await;
        let run = f.at_work();
        {
            let mut run = run.lock().await;
            run.finalizing = true;
            run.threads = vec![("core".into(), "t1".into())];
            run.thread_ids = vec!["t1".into()];
        }
        let mut played = Played { f, run, attempt: 0, files: vec![] };
        played.work().await;
        played
    }

    /// Takes a copy of the file `paying` puts down, and lets it go on. The database stands still meanwhile: its
    /// thread may be the faster one, and a stop is carried on by whoever waits for it, so that one poll can be
    /// enough to have it stored and its file removed.
    async fn paid<T>(&mut self, paying: impl Future<Output = T>) -> T {
        // Let go of in any case: a test that fails here drops it.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let stands = self.f.state.db.call(move |_| {
            let _ = wait.recv();
            Ok(())
        });
        let mut stands = std::pin::pin!(stands);
        assert!(stands.as_mut().now_or_never().is_none(), "the database does not stand still");
        let mut paying = std::pin::pin!(paying);
        let waits = std::future::poll_fn(|cx| std::task::Poll::Ready(paying.as_mut().poll(cx).is_pending())).await;
        assert!(waits, "answered before the database had it");
        let there = fs::read_dir(self.f.data.join(DIR)).unwrap().map(|entry| fs::read(entry.unwrap().path()).unwrap());
        let there = there.collect::<Vec<_>>();
        assert!(!there.is_empty(), "nothing was put down before the first wait");
        self.files.extend(there);
        drop(go);
        self.f.answered(paying).await
    }

    /// The run goes on: an attempt of the member, stored as every step of a run is.
    async fn work(&mut self) {
        self.attempt += 1;
        let (n, state) = (self.attempt, self.f.state.clone());
        let again = json!({"status": "RUNNING", "attempt": n, "receipt": null});
        state.db.call(move |conn| runs::update_thread(conn, "t1", &again)).await.unwrap();
        let mut run = self.run.lock().await;
        run.attempts_mut().push(json!({"id": format!("a{n}"), "taskId": "core", "threadId": "t1"}));
        pay_for(&mut run, &format!("a{n}"), "worker");
        run.candidate_sha = format!("sha{n}");
        run.evidence.insert("candidateSha".into(), json!(format!("sha{n}")));
        persist(&state, &run, "RUNNING").await.unwrap();
    }

    async fn deliver(&mut self) {
        let (n, state, run) = (self.attempt, self.f.state.clone(), self.run.clone());
        let run = run.lock().await;
        let mut receipt = receipt();
        // Another one every time: an attempt can be handed in twice.
        receipt["summary"] = json!(format!("done {n}, {}", self.files.len()));
        let patch = json!({"receipt": receipt, "status": "DONE", "progress": 100, "attempt": n});
        self.paid(keep_run(&state, &run, "RUNNING", Some(("t1".into(), patch)))).await.unwrap();
    }

    async fn review(&mut self) {
        let (n, state, run) = (self.attempt, self.f.state.clone(), self.run.clone());
        let mut run = run.lock().await;
        pay_for(&mut run, &format!("r{n}"), "review");
        run.evidence.insert("review".into(), json!({"sha": format!("sha{n}"), "passed": true}));
        self.paid(keep_run(&state, &run, "REVIEWING", None)).await.unwrap();
    }

    /// The user ends the member's task.
    async fn end_task(&mut self) {
        self.run.lock().await.stops.end_task("core");
        let ended = |conn: &mut Connection| stopping::record_ended(conn, Some(RUN), "core", "t1", "已由指挥官手动终止");
        self.f.state.db.call(ended).await.unwrap();
    }

    async fn stop(&mut self) {
        let mut message = repo::message_value(tables::text_message(&self.f.session, ("system", "系统"), "SYSTEM_EVENT", "停"));
        message["id"] = json!(format!("{CLICK}{}", self.files.len()));
        let stopping = stop(&self.f.state, &self.f.session, vec![Click { message, idle: true }], vec![RUN.into()]);
        // This clock runs ahead of the database, so the answer may come before it is stored.
        self.paid(stopping).await;
        self.f.until_no_file().await;
    }

    async fn end(&mut self) {
        let (state, run) = (self.f.state.clone(), self.run.clone());
        let run = run.lock().await;
        self.paid(keep(&state, &run, "BLOCKED", SAID, ("claude", "主控"))).await;
    }

    async fn other_records(&mut self) {
        let (state, session) = (self.f.state.clone(), self.f.session.clone());
        let row = row(&self.f);
        self.paid(usage(&state, row)).await.unwrap();
        let payload = json!({"planId": format!("p{}", self.files.len()), "planMarkdown": "# p", "proposedTasks": []});
        let record = plan(&session, ("claude", "主控"), None, &format!("msg_plan{}", self.files.len()), &payload, None);
        self.paid(store(&state, record, |tx, record| put(tx, record).map(|_| ()))).await.unwrap();
    }
}

fn pay_for(run: &mut Run, id: &str, role: &str) {
    let calls = run.evidence.entry("calls").or_insert_with(|| json!([]));
    calls.as_array_mut().unwrap().push(json!({"id": id, "role": role, "status": "completed", "input": 7}));
}

fn ids(run: &Value, list: &str) -> Vec<String> {
    entries(run, list).map(|(id, _)| id.to_string()).collect()
}

/// Random histories: whatever happened, and with any of the files of it still there, a new kernel changes
/// nothing by reading them. Then the run is taken up again by that kernel, and it all goes on.
#[test]
fn files_that_stay_never_change_anything() {
    for seed in 1..=24_u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut roll = move |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) % sides
        };
        let data = Arc::new(util::test_dir("late-replay"));
        let mut files: Vec<Vec<u8>> = vec![];
        let (mut session, mut attempt, mut history) = (None, 0, vec![]);
        for _ in 0..3 {
            let steps: Vec<u64> = (0..5).map(|_| roll(8)).collect();
            history.push(steps.clone());
            let what = format!("seed {seed}, {history:?}");
            // One kernel, killed at the end of it.
            (session, attempt, files) = kernel(async {
                let mut p = match session.take() {
                    None => Played::new(Fixture::on(data.clone()).await).await,
                    Some(session) => {
                        let f = Fixture::again(data.clone(), session).await;
                        // As a click on "continue" has it.
                        let mut stored = f.run().await;
                        let run = f.at_work();
                        {
                            let mut run = run.lock().await;
                            run.finalizing = true;
                            run.threads = vec![("core".into(), "t1".into())];
                            run.thread_ids = vec!["t1".into()];
                            for list in PAID {
                                run.evidence.insert(list.into(), stored[list].take());
                            }
                            run.evidence.insert("feedbackId".into(), json!(""));
                        }
                        let mut p = Played { f, run, attempt, files: std::mem::take(&mut files) };
                        p.work().await;
                        p
                    }
                };
                for step in steps {
                    match step {
                        0 | 1 => p.deliver().await,
                        2 | 3 => p.work().await,
                        4 => p.review().await,
                        5 => p.end_task().await,
                        6 => p.other_records().await,
                        _ => p.stop().await,
                    }
                }
                if p.attempt % 2 == 0 {
                    p.end().await;
                }
                (Some(p.f.session.clone()), p.attempt, p.files)
            });
            kernel(async {
                let f = Fixture::again(data.clone(), session.clone().unwrap()).await;
                f.nothing_new(&files, &format!("{what}, at work")).await;
                f.state.db.call(runs::recover).await.unwrap();
                f.nothing_new(&files, &format!("{what}, marked")).await;
            });
        }
    }
}

/// The scenes of the acceptance: the file of the delivery could not be removed, and the run was reviewed, or
/// done anew, by the same kernel. What the next kernel finds is as it was.
#[test]
fn a_delivery_whose_file_stays_takes_nothing_back() {
    for rework in [false, true] {
        let data = Arc::new(util::test_dir(&format!("late-held-{rework}")));
        let (session, files) = kernel(async {
            let mut p = Played::new(Fixture::on(data.clone()).await).await;
            p.deliver().await;
            p.review().await;
            if rework {
                p.work().await;
                p.deliver().await;
                p.review().await;
            }
            p.end().await;
            (p.f.session.clone(), p.files)
        });
        kernel(async {
            let f = Fixture::again(data.clone(), session).await;
            let run = f.run().await;
            let calls = if rework { vec!["a1", "r1", "a2", "r2"] } else { vec!["a1", "r1"] };
            assert_eq!(
                (ids(&run, "calls"), &run["candidateSha"]),
                (calls.iter().map(|c| c.to_string()).collect(), &json!(if rework { "sha2" } else { "sha1" }))
            );
            f.nothing_new(&files[..1], &format!("rework: {rework}")).await;
        });
    }
}

/// A file that was never stored, of a kernel that is gone, though the next one went on with the run: what was
/// paid for is added, and nothing goes back to what it was.
#[test]
fn a_run_that_went_on_only_gains_by_an_older_snapshot() {
    for (end, ended) in [(false, false), (true, false), (false, true)] {
        let what = format!("end: {end}, ended since: {ended}");
        let data = Arc::new(util::test_dir("late-older"));
        let (session, file) = kernel(async {
            let mut p = Played::new(Fixture::on(data.clone()).await).await;
            let writer = p.f.writer();
            let (state, run) = (p.f.state.clone(), p.run.clone());
            {
                let mut run = run.lock().await;
                pay_for(&mut run, "lost", "review");
                run.evidence.insert("review".into(), json!({"sha": "sha1", "passed": true}));
                if end {
                    p.paid(keep(&state, &run, "PUBLISHED", SAID, ("claude", "主控"))).await;
                } else {
                    assert!(p.paid(keep_run(&state, &run, "REVIEWING", None)).await.is_err());
                }
            }
            drop(writer);
            (p.f.session.clone(), p.files.remove(0))
        });
        for entry in fs::read_dir(data.join(DIR)).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        kernel(async {
            let f = Fixture::again(data.clone(), session).await;
            let run = f.at_work();
            run.lock().await.finalizing = true;
            let mut p = Played { f, run, attempt: 1, files: vec![] };
            p.work().await;
            if ended {
                p.end().await;
            }
            let before = p.f.run().await;
            logging::taken_for_test();
            p.f.put_back(&[file]);
            replay(&p.f.data, &p.f.state.db).await;
            let after = p.f.run().await;
            assert!(ids(&after, "calls").contains(&"lost".to_string()), "{what}: {after}");
            for (key, was) in
                before.as_object().unwrap().iter().filter(|(key, _)| !["calls", "attempts", "revision"].contains(&key.as_str()))
            {
                assert_eq!(&after[key], was, "{what}: {key}");
            }
            for list in PAID {
                assert!(ids(&before, list).iter().all(|id| ids(&after, list).contains(id)), "{what}: {list} of {after}");
            }
            assert_eq!(p.f.said().await.len(), usize::from(ended), "{what}");
            assert_eq!(dropped_for(), if end { vec!["运行后来又往前走了"] } else { vec![] }, "{what}");
        });
    }
}

/// The user ended the task before its delivery got into the database: the receipt is kept, the task stays
/// ended. So it is if only the run says that it was ended.
#[test]
fn a_task_the_user_ended_is_never_called_done() {
    for by_run in [false, true] {
        kernel(async {
            let f = Fixture::new(&format!("late-user-{by_run}")).await;
            let mut p = Played::new(f).await;
            let writer = p.f.writer();
            let (state, run) = (p.f.state.clone(), p.run.clone());
            let patch = json!({"receipt": receipt(), "status": "DONE", "progress": 100, "latestLine": "交付", "attempt": 1});
            assert!(p.paid(keep_run(&state, &*run.lock().await, "RUNNING", Some(("t1".into(), patch)))).await.is_err());
            writer.execute_batch("COMMIT").unwrap();
            let ended = move |conn: &mut Connection| {
                stopping::record_ended(conn, Some(RUN), "core", "t1", "已由指挥官手动终止")?;
                if by_run {
                    runs::update_thread(conn, "t1", &json!({"reworkReason": null}))?;
                }
                Ok(())
            };
            p.f.state.db.call(ended).await.unwrap();
            p.f.until_no_file().await;
            let thread = p.f.thread().await;
            let line = json!("已由指挥官手动终止");
            assert_eq!((&thread["status"], &thread["latestLine"]), (&json!("FAILED"), &line), "by the run: {by_run}, {thread}");
            assert_eq!(thread["receipt"], receipt());
            assert_eq!(p.f.run().await["endedTasks"], json!(["core"]));
        });
    }
}

/// The next record of the run is put down while an earlier one is being stored: its file stays, and has what
/// the earlier one brought.
#[tokio::test(start_paused = true)]
async fn a_newer_file_does_not_go_with_an_older_record() {
    let f = Fixture::new("late-newer-file").await;
    f.prepare().await;
    let of = |n: i64, threads| Record::Run {
        run_id: RUN.into(),
        snapshot: json!({"sessionId": f.session, "phase": "RUNNING", "n": n, STAMP: ["k", n]}),
        message: None,
        threads,
    };
    let older = of(1, vec![("t1".to_string(), json!({"receipt": receipt(), "status": "DONE", "attempt": 1}))]);
    let (newer, data) = (of(2, vec![]), f.data.to_path_buf());
    let job = move |tx: &Transaction, record: &Record| {
        put(tx, record)?;
        put_down(&data, newer.clone()).1.map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(())
    };
    f.answered(store(&f.state, older.clone(), job)).await.unwrap();
    let there = read(&file_named(&f.data, RUN)).expect("the newer file went with the older record");
    let Record::Run { snapshot, threads, .. } = &there else { panic!("{there:?}") };
    assert_eq!((&snapshot["n"], threads.len()), (&json!(2), 1));
    assert_eq!(f.run().await["n"], 1);
    assert_eq!((f.restart().await.0, f.run().await["n"].clone(), f.files()), (1, json!(2), 0));
}

/// Every record of the matrix, stored and read again by a kernel with another name.
#[test]
fn another_kernel_reads_every_kind_of_file_again() {
    for kind in [Kind::End, Kind::Delivery, Kind::Evidence, Kind::Plan, Kind::Answer, Kind::Usage] {
        let data = Arc::new(util::test_dir(&format!("late-other-{kind:?}")));
        let (session, files) = kernel(async {
            let mut p = Played::new(Fixture::on(data.clone()).await).await;
            // Paid for in the kernel whose database thread `paid` lets work: this clock does not wait for another.
            let (state, session, run) = (p.f.state.clone(), p.f.session.clone(), p.run.clone());
            p.paid(pay(&state, &session, &run, kind)).await;
            // The run goes on, unless that was its end.
            if kind != Kind::End {
                p.work().await;
            }
            assert_eq!(p.files.len(), 1, "{kind:?}");
            (p.f.session.clone(), p.files)
        });
        kernel(async {
            let f = Fixture::again(data.clone(), session).await;
            f.nothing_new(&files, &format!("{kind:?}")).await;
        });
    }
}

/// The file of an end could not be removed, and the run is taken up again, by the same kernel or the next
/// one: what is paid for then is stored, though it comes into the file of an end that is stored already.
#[test]
fn what_is_paid_for_after_an_end_whose_file_stays_is_stored() {
    async fn goes_on(mut p: Played, end: &[u8], what: &str) {
        p.run.lock().await.evidence.insert("feedbackId".into(), json!(""));
        p.work().await;
        fs::create_dir_all(p.f.data.join(DIR)).unwrap();
        fs::write(file_named(&p.f.data, RUN), end).unwrap();
        p.review().await;
        let run = p.f.run().await;
        assert!(ids(&run, "calls").contains(&"r2".to_string()), "{what}: the paid review is not in the database: {run}");
        assert_eq!((&run["phase"], &run["feedbackId"]), (&json!("REVIEWING"), &json!("")), "{what}");
        assert_eq!((p.f.said().await.len(), p.f.files()), (1, 0), "{what}: the end was said again");
        let files = std::mem::take(&mut p.files);
        p.f.nothing_new(&files, what).await;
    }
    for same in [true, false] {
        let data = Arc::new(util::test_dir("late-end-stays"));
        let left = kernel(async {
            let mut p = Played::new(Fixture::on(data.clone()).await).await;
            p.end().await;
            let end = p.files[0].clone();
            if same {
                goes_on(p, &end, "the same kernel").await;
                return None;
            }
            Some((p.f.session.clone(), end))
        });
        let Some((session, end)) = left else { continue };
        kernel(async {
            let f = Fixture::again(data.clone(), session).await;
            let run = f.at_work();
            {
                let mut run = run.lock().await;
                run.finalizing = true;
                run.threads = vec![("core".into(), "t1".into())];
                run.thread_ids = vec!["t1".into()];
            }
            goes_on(Played { f, run, attempt: 1, files: vec![] }, &end, "the next kernel").await;
        });
    }
}

/// Nothing of the kernel that left a file ever got into the database, and the stored run has done more: the
/// file adds what was paid for, and takes nothing back.
#[tokio::test(start_paused = true)]
async fn a_file_of_a_kernel_the_run_does_not_know_takes_nothing_back() {
    let f = Fixture::new("late-unknown").await;
    let mut now = f.run().await;
    now[STAMP] = json!(["known", 3]);
    now["calls"] = json!([{"id": "ours"}]);
    now["candidateSha"] = json!("sha2");
    let mut snapshot = now.clone();
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &now)).await.unwrap();
    snapshot[STAMP] = json!(["unknown", 9]);
    snapshot["calls"] = json!([{"id": "theirs"}]);
    snapshot["candidateSha"] = json!("sha1");
    keep_file(&f.data, &Record::Run { run_id: RUN.into(), snapshot, message: None, threads: vec![] });
    assert_eq!(replay(&f.data, &f.state.db).await.0, 1);
    let run = f.run().await;
    assert_eq!((ids(&run, "calls"), &run["candidateSha"]), (vec!["ours".to_string(), "theirs".into()], &json!("sha2")), "{run}");
}

/// The kernel was killed before the end of a run was stored. The session does not count as working for ever
/// by that: nobody could send it a scheduled turn. Neither if the lock is still taken at the start.
#[tokio::test(start_paused = true)]
async fn a_session_whose_run_ends_at_a_start_is_at_rest() {
    for (busy, phase, rests) in
        [(false, "BLOCKED", "IDLE"), (true, "BLOCKED", "IDLE"), (false, "PUBLISHED", "IDLE"), (false, "at work", "EXECUTING")]
    {
        let what = format!("busy: {busy}, {phase}");
        let mut f = Fixture::new("late-rest").await;
        f.set_status("EXECUTING").await;
        let mut end = f.end().await;
        if let Record::Run { snapshot, .. } = &mut end
            && phase != "at work"
        {
            snapshot["phase"] = json!(phase);
        }
        if phase == "at work" {
            // Another run of the session, whose end is on its way too.
            let session = f.session.clone();
            let other = json!({"sessionId": session, "phase": "REVIEWING", "threadIds": [], "goal": "g"});
            f.state.db.call(move |conn| runs::save_run(conn, "run_other", &other)).await.unwrap();
        }
        keep_file(&f.data, &end);
        let writer = busy.then(|| f.writer());
        let (stored, waiting, _) = replay(&f.data, &f.state.db).await;
        assert_eq!((stored, waiting.0.len()), if busy { (0, 1) } else { (1, 0) }, "{what}");
        if let Some(writer) = writer {
            assert_eq!(f.status().await, "EXECUTING", "{what}");
            writer.execute_batch("COMMIT").unwrap();
            waiting.go_on(&f.state);
            f.until_no_file().await;
            let told = std::iter::from_fn(|| f.events.try_recv().ok()).filter(|e| e["type"] == "SESSION_UPDATED");
            assert_eq!(told.last().unwrap()["session"]["planStatus"], rests, "{what}: the page is told");
        }
        assert_eq!((f.status().await, f.said().await.len()), (json!(rests), 1), "{what}");
    }
}

// ---- a run held up by a file ----

/// The words and the refusal are one answer: a result that waits, a file that cannot be read, one that has
/// outlived its use.
#[tokio::test(start_paused = true)]
async fn a_run_is_held_up_by_what_is_really_there() {
    let f = Fixture::new("late-held-up").await;
    assert_eq!(held_up(&f.state, RUN, "这样收场。").await, None);
    let end = f.end().await;
    let writer = f.writer();
    keep_file(&f.data, &end);
    let why = held_up(&f.state, RUN, "这样收场。").await.unwrap();
    assert!(why.contains(RUN) && why.contains("等着存进数据库") && why.ends_with("这样收场。"), "{why}");
    writer.execute_batch("COMMIT").unwrap();
    // Stored, and the file could not be removed.
    let stored = end.clone();
    f.state.db.call(move |conn| put(conn, &stored)).await.unwrap();
    assert_eq!((held_up(&f.state, RUN, "这样收场。").await, f.files()), (None, 1));
    fs::write(file_of(&f.data, &end), "{\"kind\":\"run\"").unwrap();
    let why = held_up(&f.state, RUN, "这样收场。").await.unwrap();
    assert!(why.contains(RUN) && why.contains("补记读不了") && why.ends_with("这样收场。"), "{why}");
    assert!(!why.contains("数据库") && !why.contains("稍后"), "{why}");
}

// ---- stops ----

impl Fixture {
    fn click(&self, at: i64) -> Click {
        let mut message = repo::message_value(tables::text_message(&self.session, ("system", "系统"), "SYSTEM_EVENT", "停"));
        message["id"] = json!(format!("{CLICK}{at}"));
        message["timestamp"] = json!(at);
        Click { message, idle: true }
    }

    pub(super) async fn status(&self) -> Value {
        let session = self.session.clone();
        self.state.db.call(move |conn| repo::get_session(conn, &session)).await.unwrap().unwrap()["planStatus"].clone()
    }

    pub(super) async fn set_status(&self, status: &'static str) {
        let session = self.session.clone();
        self.state.db.call(move |conn| tables::set_status(conn, &session, status, None)).await.unwrap();
    }
}

/// The lock is taken: the stop answers all the same, and is there after this kernel was killed, the next
/// one found the lock taken too, and that one was killed as well.
#[test]
fn a_stop_holds_whatever_becomes_of_the_kernel() {
    let data = Arc::new(util::test_dir("late-stop"));
    let (session, writer) = kernel(async {
        let f = Fixture::on(data.clone()).await;
        f.set_status("EXECUTING").await;
        let writer = f.writer();
        let begun = tokio::time::Instant::now();
        assert!(!f.answered(stop(&f.state, &f.session, vec![f.click(util::now_ms())], vec![RUN.into()])).await);
        assert!(begun.elapsed() <= STOP_ANSWER * 2, "answered only after {:?}", begun.elapsed());
        assert_eq!(f.files(), 1);
        (f.session.clone(), writer)
    });
    kernel(async {
        let f = Fixture::again(data.clone(), session.clone()).await;
        let waiting = at_start(&f.data, &f.state.db).await.unwrap_or_else(|e| panic!("no start: {}", e.message));
        assert_eq!((waiting.0.len(), f.files()), (1, 1));
    });
    writer.execute_batch("COMMIT").unwrap();
    for start in 1..=2 {
        kernel(async {
            let f = Fixture::again(data.clone(), session.clone()).await;
            at_start(&f.data, &f.state.db).await.unwrap();
            let run = f.run().await;
            assert_eq!((&run["cancelled"], &run["phase"]), (&json!(true), &json!("INTERRUPTED")), "start {start}");
            assert_eq!((f.status().await, f.files()), (json!("IDLE"), 0));
            let session = f.session.clone();
            let all = f.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
            assert_eq!(all.iter().filter(|m| m["content"] == "停").count(), 1, "{all:?}");
        });
    }
}

/// Two clicks while the lock is taken: both are told, once. A session that has gone on since is not idle.
#[tokio::test(start_paused = true)]
async fn a_stop_that_is_stored_late_leaves_alone_what_came_after_it() {
    for (spoke, works) in [(false, false), (true, false), (false, true)] {
        let f = Fixture::new(&format!("late-stop-{spoke}-{works}")).await;
        f.set_status("EXECUTING").await;
        for at in [1, 2] {
            let (_, placed) = put_down(
                &f.data,
                Record::Stop { session_id: f.session.clone(), clicks: vec![f.click(at)], runs: vec![RUN.into()], not_started: vec![] },
            );
            placed.unwrap();
        }
        assert_eq!(f.files(), 1);
        let session = f.session.clone();
        let since = move |conn: &mut Connection| {
            if spoke {
                tables::add_message(conn, &session, ("user", "u"), "USER_TEXT", "再来")?;
            }
            if works {
                runs::save_run(conn, "run_next", &json!({"sessionId": session, "phase": "RUNNING", "threadIds": [], "goal": "g"}))?;
            }
            Ok(())
        };
        f.state.db.call(since).await.unwrap();
        assert_eq!(replay(&f.data, &f.state.db).await.0, 1);
        assert_eq!(f.status().await, if spoke || works { "EXECUTING" } else { "IDLE" }, "spoke {spoke}, works {works}");
        let session = f.session.clone();
        let all = f.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
        assert_eq!(all.iter().filter(|m| m["content"] == "停").count(), 2);
        assert_eq!(f.run().await["cancelled"], true);
    }
}

/// A plan and the stop that came after it wait together. Whichever is stored first, the card stands below
/// the stop and says what it is; once.
#[test]
fn a_plan_that_comes_after_the_stop_stands_below_it() {
    for (placeholder, live) in [(false, false), (true, false), (true, true), (false, true)] {
        let what = format!("placeholder: {placeholder}, live: {live}");
        let data = Arc::new(util::test_dir("late-stop-plan"));
        let (session, files) = kernel(async {
            let mut f = Fixture::on(data.clone()).await;
            f.prepare_without_run().await;
            let session = f.session.clone();
            let waits =
                move |conn: &mut Connection| tables::add_message(conn, &session, ("claude", "主控"), "SUPERVISOR_PLAN", "正在深度思考");
            let waits = if placeholder { f.state.db.call(waits).await.unwrap()["id"].as_str().map(str::to_string) } else { None };
            let writer = f.writer();
            let payload = json!({"planId": "p1", "planMarkdown": "# p", "proposedTasks": []});
            let record = plan(&f.session, ("claude", "主控"), waits.as_deref(), "msg_plan", &payload, None);
            assert!(f.answered(store(&f.state, record, |tx, record| put(tx, record).map(|_| ()))).await.is_err());
            // A minute later by the wall clock, which these times are.
            let click = f.click(util::now_ms() + 60_000);
            assert!(!f.answered(stop(&f.state, &f.session, vec![click], vec![])).await);
            f.told();
            let files: Vec<_> = fs::read_dir(f.data.join(DIR)).unwrap().map(|e| fs::read(e.unwrap().path()).unwrap()).collect();
            assert_eq!(files.len(), 2);
            writer.execute_batch("COMMIT").unwrap();
            if live {
                f.until_no_file().await;
                f.tick().await;
                let mut told = f.told();
                let mut seen = vec![];
                told.retain(|m| {
                    !seen.contains(&m["id"]) && {
                        seen.push(m["id"].clone());
                        true
                    }
                });
                let told: Vec<_> = told.iter().map(|m| m["content"].as_str().unwrap()).collect();
                assert_eq!(told, ["停", LATE_PLAN, "# p"], "{what}");
            }
            (f.session.clone(), files)
        });
        kernel(async {
            let f = Fixture::again(data.clone(), session).await;
            at_start(&f.data, &f.state.db).await.unwrap();
            let session = f.session.clone();
            let all = f.state.db.call(move |conn| repo::list_messages(conn, &session)).await.unwrap();
            let words: Vec<_> = all.iter().filter_map(|m| m["content"].as_str().filter(|c| !c.is_empty())).collect();
            let mut expected = if placeholder { vec![PLACE_OF_LATE_PLAN] } else { vec![] };
            expected.extend(["停", LATE_PLAN, "# p"]);
            assert_eq!(words, expected, "{what}");
            let card = all.last().unwrap();
            assert_eq!((&card["type"], &card["planPayload"]["status"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING")), "{what}");
            assert_eq!(f.status().await, "AWAITING_PLAN_APPROVAL");
            f.nothing_new(&files, &what).await;
        });
    }
}

/// A file of a "go on" that came to nothing, read after the run was made what it was before the click: what was paid
/// for is on record, and what the user can merge stays as it is, whether that go had ended by then or not.
#[test]
fn a_file_of_a_go_that_is_undone_changes_nothing_that_stands() {
    kernel(async {
        let f = Fixture::new("late-go").await;
        let mut stands = f.run().await;
        for (key, value) in [
            ("phase", json!("REVIEWED")),
            ("settled", json!(true)),
            ("candidateSha", json!("before")),
            ("review", json!({"sha": "before"})),
            ("attempts", json!([{"id": "1", "taskId": "a"}])),
            ("leftBehind", json!([null])),
        ] {
            stands[key] = value;
        }
        for (phase, continued) in [("RUNNING", json!({"phase": "REVIEWED"})), ("REVIEWED", Value::Null)] {
            let mut file = stands.clone();
            for (key, value) in [
                ("phase", json!(phase)),
                ("continued", continued),
                ("candidateSha", json!("new")),
                ("review", json!({"sha": "new"})),
                ("attempts", json!([{"id": "1", "taskId": "a", "invalidated": true}, {"id": "2", "taskId": "a"}])),
                ("calls", json!([{"id": "2"}])),
                ("leftBehind", Value::Null),
            ] {
                file[key] = value;
            }
            let now = stands.clone();
            let read = move |conn: &mut Connection| {
                let id = now["runId"].as_str().unwrap().to_string();
                runs::save_run(conn, &id, &now)?;
                missing(conn, &id, &file, None, &[])
            };
            let next = f.state.db.call(read).await.unwrap().run.unwrap();
            for key in ["phase", "candidateSha", "review", "leftBehind"] {
                assert_eq!(next[key], stands[key], "{phase}: {key}");
            }
            assert_eq!(
                next["attempts"],
                json!([{"id": "2", "taskId": "a", "invalidated": true, "aside": true}, {"id": "1", "taskId": "a"}])
            );
            assert_eq!(ids(&next, "calls"), ["2"], "{phase}");
        }
    });
}
