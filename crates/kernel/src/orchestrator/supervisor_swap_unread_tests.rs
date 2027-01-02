//! SUPSWAP-T: who leads cannot be read at the moment it counts, and who reviews a run that has begun.

use std::ops::Range;
use std::sync::atomic::AtomicUsize;

use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;

use super::*;
use crate::local::work;

/// Every read.
const ALL: Range<usize> = 0..usize::MAX;

/// From now on the reads of the conversation whose numbers are in `fails` fail. How many reads there were.
fn cannot_be_read(conn: &Connection, fails: Range<usize>) -> Arc<AtomicUsize> {
    let reads = Arc::new(AtomicUsize::new(0));
    let here = reads.clone();
    conn.create_scalar_function("readable", 0, FunctionFlags::SQLITE_UTF8, move |_| {
        if fails.contains(&here.fetch_add(1, Ordering::SeqCst)) {
            return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR), None));
        }
        Ok(1)
    })
    .unwrap();
    conn.execute_batch(
        "ALTER TABLE sessions RENAME TO sessions_kept;
         CREATE VIEW sessions AS SELECT * FROM sessions_kept WHERE readable() = 1;
         CREATE TRIGGER sessions_written INSTEAD OF UPDATE ON sessions BEGIN
             UPDATE sessions_kept SET plan_status = NEW.plan_status, progress = NEW.progress, updated_at = NEW.updated_at WHERE id = OLD.id;
         END;",
    )
    .unwrap();
    reads
}

fn readable_again(conn: &Connection) {
    conn.execute_batch("DROP VIEW sessions; ALTER TABLE sessions_kept RENAME TO sessions").unwrap();
}

impl Case {
    /// The card of claude, who leads: of the two only claude can review.
    async fn of_claude() -> Case {
        let case = Case::new(true).await;
        case.change("UPDATE messages SET sender_id = 'claude', sender_name = 'CLAUDE' WHERE session_id = ?1 AND id = 'm1'").await;
        case.led_by("claude").await;
        case
    }

    async fn on_db<T: Send + 'static>(&self, job: impl FnOnce(&Connection) -> T + Send + 'static) -> T {
        self.e.state.db.call(move |conn| Ok(job(conn))).await.unwrap()
    }

    /// The reads in `fails` fail from the moment `key` is reached.
    fn unread_from(&self, key: &str, fails: Range<usize>) -> Arc<AtomicBool> {
        let reached = Arc::new(AtomicBool::new(false));
        let here = reached.clone();
        test_hook::arm(&format!("{key}:{}", self.sid), move |state| async move {
            state.db.call(move |conn| Ok(cannot_be_read(conn, fails))).await.unwrap();
            here.store(true, Ordering::SeqCst);
        });
        reached
    }

    async fn card(&self) -> Value {
        self.messages().await.into_iter().find(|m| m["planPayload"].is_object()).unwrap()
    }

    fn registered(&self) -> usize {
        self.e.state.orchestrator.registry().all().len()
    }

    async fn resume(&self, run: &Value, key: &str) -> Result<(), String> {
        let seen = self.e.preview(run).await;
        let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": key,
            "shown": seen["shown"]});
        let id = run["runId"].as_str().unwrap();
        recovery_ops::confirm(&self.e.state, &self.sid, id, &go).await.map(drop).map_err(|e| e.message)
    }
}

const ASKING: &str = "核对现在的主控时出错";

/// Approved and registered, and who leads now cannot be read: that is no yes.
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_run_does_not_begin_when_who_leads_cannot_be_read() {
    for stays in [false, true] {
        let mut case = Case::of_claude().await;
        // The stop is found by the id of the run, which the other tests have as well.
        let (plan, run) = if stays { ("p_unread_stays", "run_p_unread_stays") } else { ("p_unread_once", "run_p_unread_once") };
        case.change(&format!(
            "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.planId', '{plan}') WHERE session_id = ?1 AND id = 'm1'"
        ))
        .await;
        let (arrived, go_on) = work::test_hooks::pause_dispatch(run, work::test_hooks::DispatchAt::Registered);
        let meanwhile = async {
            arrived.await.unwrap();
            assert_eq!(case.registered(), 1, "stays={stays}");
            let reads = case.on_db(move |conn| cannot_be_read(conn, if stays { ALL } else { 0..1 })).await;
            go_on.send(()).unwrap();
            reads
        };
        let (told, reads) = tokio::join!(case.approve(plan, "m1", Caller::Sync), meanwhile);
        let told = told.expect_err("started");
        case.on_db(readable_again).await;
        assert!(reads.load(Ordering::SeqCst) > 0);
        assert!(told.starts_with(&format!("{ASKING}。这一轮没有开始")), "stays={stays}: {told}");
        assert!(!told.contains("这份方案是"), "it is not known that another one leads: {told}");
        assert_eq!((case.started(), case.registered()), (0, 0), "stays={stays}");
        let card = case.card().await;
        if stays {
            // Nor can the card be put back then. It says so, and the next click or the next start does it.
            assert!(told.contains("没能把方案放回待批准，重新打开程序后会放回"), "{told}");
            assert_eq!(card["planPayload"]["status"], "APPROVED", "{card}");
            case.e.restart().await;
        } else {
            assert!(told.contains("方案回到了待批准") && told.contains("重新批准"), "{told}");
            assert!(card["planPayload"]["notBegun"]["why"].as_str().unwrap().starts_with(ASKING), "{card}");
        }
        let card = case.card().await;
        assert_eq!(card["planPayload"]["status"], "PENDING", "stays={stays}: {card}");
        assert_eq!(case.runs().await[0]["notBegun"], true, "stays={stays}");
        // What is told can be done.
        case.approve(plan, "m1", Caller::Sync).await.unwrap();
        let run = case.ended().await;
        assert_eq!((&run["phase"], case.started()), (&json!("PUBLISHED"), 1), "stays={stays}: {run}");
        case.e.f.shutdown_current().await;
    }
}

/// The same for a plan that begins by itself and for "go on": the run waits in the recovery list, and can go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_a_click_on_its_card_waits_when_who_leads_cannot_be_read() {
    let mut case = Case::new(false).await;
    let reached = case.unread_from("dispatch_registers", 0..1);
    let told = case.propose().await.expect_err("started");
    case.on_db(readable_again).await;
    assert!(reached.load(Ordering::SeqCst));
    assert!(told.starts_with(&format!("方案没有开始，也没有派工：{ASKING}。")) && told.contains("继续剩余任务"), "{told}");
    let run = case.runs().await.remove(0);
    assert_eq!((&run["phase"], case.started(), case.registered()), (&json!("INTERRUPTED"), 0, 0), "{run}");
    assert!(recovery::visible(&case.e.state, &run) && has(&case.e.preview(&run).await, "resume"), "{run}");

    let reached = case.unread_from("dispatch_registers", 0..1);
    let told = case.resume(&run, "unread").await.expect_err("went on");
    case.on_db(readable_again).await;
    assert!(reached.load(Ordering::SeqCst) && told.contains(ASKING), "{told}");
    let run = case.runs().await.remove(0);
    assert_eq!((&run["phase"], case.started(), case.registered()), (&json!("INTERRUPTED"), 0, 0), "{run}");
    assert!(recovery::visible(&case.e.state, &run), "{run}");
    case.resume(&run, "again").await.unwrap();
    let run = case.ended().await;
    assert_eq!((&run["supervisorId"], case.started()), (&json!(BEFORE), 1), "{run}");
    case.e.f.shutdown_current().await;
}

/// Whichever read of the conversation fails on the way of an approval, the one in the transaction that writes the
/// record among them: nobody is started, and the card can be approved.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_starts_nobody_whichever_read_of_the_conversation_fails() {
    let mut case = Case::new(true).await;
    let (mut nth, mut refusals) = (0, Vec::new());
    loop {
        let card = shown::plan_card(&case.e.state, &case.sid, "p1", Some("m1"), &json!({})).await.unwrap();
        let req = json!({"planId": "p1", "messageId": "m1", "revisionCount": 0, "shown": card["digest"]});
        let failing = nth;
        case.on_db(move |conn| cannot_be_read(conn, failing..failing + 1)).await;
        let answer = approve::approve_as(&case.e.state, &case.sid, &req, Caller::Sync).await;
        let started = case.started();
        case.on_db(readable_again).await;
        let Err(refused) = answer else { break };
        assert_eq!((started, case.registered()), (0, 0), "read {nth}: {}", refused.message);
        let card = case.card().await;
        assert_eq!(card["planPayload"]["status"], "PENDING", "read {nth}: {} {card}", refused.message);
        refusals.push(refused.message);
        nth += 1;
        assert!(nth < 40, "it never begins: {refusals:?}");
    }
    assert!(refusals.iter().any(|told| told.contains(ASKING)), "it never came to the registration: {refusals:?}");
    assert_eq!(case.ended().await["supervisorId"], BEFORE);
    case.e.f.shutdown_current().await;
}

/// A plan that was to begin by itself is stored, and the conversation cannot be read: nothing begins, then or later,
/// and the plan that was paid for comes as a card.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_does_not_begin_by_itself_when_the_conversation_cannot_be_read() {
    // All reads, or only those of who leads at the start of the transaction.
    for fails in [ALL, 0..2] {
        let mut case = Case::new(false).await;
        let reached = case.unread_from("plan_stored", fails);
        let told = case.propose().await.expect_err("started");
        assert!(reached.load(Ordering::SeqCst));
        assert!(told.contains("方案已经做好，也保住了") && !told.contains("这份方案是"), "{told}");
        assert_eq!((case.started(), case.registered()), (0, 0));
        case.on_db(readable_again).await;
        let began = Instant::now();
        while case.messages().await.iter().all(|m| !m["planPayload"].is_object()) {
            assert!(began.elapsed() < LIMIT, "the plan never came");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        case.assert_waits("stored later").await;
        case.e.f.shutdown_current().await;
    }
}

/// Without the names of the members the ids say who it is. It is refused all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_of_another_is_refused_without_the_names_too() {
    let mut case = Case::new(false).await;
    let (sid, reached) = (case.sid.clone(), Arc::new(AtomicBool::new(false)));
    let here = reached.clone();
    test_hook::arm(&format!("plan_stored:{sid}"), move |state| async move {
        let changed = state.db.call(move |conn| {
            conn.execute("UPDATE sessions SET supervisor_agent_id = ?1 WHERE id = ?2", [NOW, &sid])?;
            Ok(conn.execute_batch("ALTER TABLE custom_agents RENAME TO custom_agents_kept")?)
        });
        changed.await.unwrap();
        here.store(true, Ordering::SeqCst);
    });
    case.propose().await.unwrap();
    case.on_db(|conn| conn.execute_batch("ALTER TABLE custom_agents_kept RENAME TO custom_agents").unwrap()).await;
    assert!(reached.load(Ordering::SeqCst));
    case.assert_waits("no names").await;
    let all = case.messages().await;
    let told =
        all.iter().filter_map(|m| m["content"].as_str()).filter(|text| text.contains("这份方案是 opencode 写的，现在的主控是 claude"));
    assert_eq!(told.count(), 1, "{all:#?}");
    case.e.f.shutdown_current().await;
}

/// A run is reviewed by whom it is recorded for: when another one leads from its start on, and when another one led
/// for a moment while it was being started.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_reviewed_by_whom_it_is_recorded_for() {
    let (author, other) = (NOW, BEFORE);
    for for_a_moment in [false, true] {
        let mut case = Case::of_claude().await;
        let seen = Arc::new(AtomicUsize::new(0));
        if for_a_moment {
            // As soon as the record is stored, and back before the run is registered and it is asked again.
            case.on_db(move |conn| {
                conn.execute_batch(&format!(
                    "CREATE TRIGGER for_a_moment AFTER INSERT ON app_settings WHEN NEW.key LIKE '%run_p1%' BEGIN
                         UPDATE sessions SET supervisor_agent_id = '{other}';
                     END;"
                ))
                .unwrap();
            })
            .await;
            let here = seen.clone();
            test_hook::arm(&format!("dispatch_registers:{}", case.sid), move |state| async move {
                let back = state.db.call(move |conn| {
                    conn.execute_batch("DROP TRIGGER for_a_moment")?;
                    Ok(conn.execute("UPDATE sessions SET supervisor_agent_id = ?1 WHERE supervisor_agent_id = ?2", [author, other])?)
                });
                here.fetch_add(back.await.unwrap(), Ordering::SeqCst);
            });
        } else {
            let (here, sid) = (seen.clone(), case.sid.clone());
            test_hook::arm(&format!("dispatch_recorded:{sid}"), move |state| async move {
                let led = state
                    .db
                    .call(move |conn| Ok(conn.execute("UPDATE sessions SET supervisor_agent_id = ?1 WHERE id = ?2", [other, &sid])?));
                here.fetch_add(led.await.unwrap(), Ordering::SeqCst);
            });
        }
        case.approve("p1", "m1", Caller::Sync).await.unwrap();
        let end = case.came_to().await;
        assert_eq!(seen.load(Ordering::SeqCst), 1, "another one never led (for_a_moment={for_a_moment})");
        assert_eq!((&end["recorded"], &end["reviewer"]), (&json!(author), &json!(author)), "for_a_moment={for_a_moment}: {end:#}");
        assert_eq!((&end["phase"], &end["passed"]), (&json!("PUBLISHED"), &json!(true)), "for_a_moment={for_a_moment}: {end:#}");
        case.e.f.shutdown_current().await;
    }
}
