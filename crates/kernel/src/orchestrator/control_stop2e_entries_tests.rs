//! STOP2E: a stop that waited for the database is replayed while something is at work that was begun after it, by each
//! real entry. The entry is held at a known place, and the record is stored just then: nothing here is a matter of time.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::plan_gate_fixture_tests::{GOAL, Office, plan};
use super::super::wrap_up::{At, Pause};
use super::super::{approve, late, mention, recovery, recovery_ops, runs, stopping, store};
use super::stop2e_tests::seed_pending_card;
use super::*;

const LIMIT: Duration = Duration::from_secs(30);

/// The user clicks on "stop" in a session that says it works though nobody does, and the database is taken: what is
/// put down then. The kernel that had the click ends, so nobody else stores it.
async fn put_down_stop(dir: &std::path::Path, sid: &str) -> late::Record {
    let state = super::super::exit_confirm::test_state_in(dir, crate::pty::PtyManager::new);
    let sid_db = sid.to_string();
    let stale = state.db.call(move |conn| {
        conn.busy_timeout(Duration::ZERO)?;
        store::set_status(conn, &sid_db, "EXECUTING", None)
    });
    stale.await.unwrap();
    let other = crate::db::open_database(dir).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let halted = stop_session(&state, sid).await.unwrap();
    assert!(!halted.stopped && !halted.stored, "{halted:?}");
    let path = late::file_named(dir, &format!("stop:{sid}"));
    let record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    state.orchestrator.shut_down();
    super::super::exit_confirm::clear_for_test(&state);
    state.db.close();
    std::fs::remove_file(&path).unwrap();
    other.execute_batch("COMMIT").unwrap();
    record
}

/// Stores `record` as `later` does. The session's status right before and after.
async fn replay(state: &Shared, sid: &str, record: &late::Record) -> (String, String) {
    let (st, sid, record) = (state.clone(), sid.to_string(), record.clone());
    let status = |conn: &rusqlite::Connection, sid: &str| -> crate::error::ApiResult<String> {
        Ok(crate::repo::get_session(conn, sid)?.unwrap()["planStatus"].as_str().unwrap().to_string())
    };
    let stored = state.db.call(move |conn| {
        let tx = conn.transaction()?;
        let before = status(&tx, &sid)?;
        late::put_live(&tx, &record, &st)?;
        let after = status(&tx, &sid)?;
        tx.commit()?;
        Ok((before, after))
    });
    stored.await.unwrap()
}

fn same(status: &str) -> (String, String) {
    (status.into(), status.into())
}

fn held(at: At) -> Arc<Pause> {
    Arc::new(Pause { at, reached: Default::default(), go: Default::default() })
}

async fn reached(pause: &Pause) {
    tokio::time::timeout(LIMIT, pause.reached.notified()).await.expect("it comes to its place");
}

/// A session on a Git project of its own, with one member.
async fn on_git(label: &str) -> (Shared, String, crate::util::TestDir, crate::util::TestDir) {
    let (data, state) = super::super::exit_confirm::test_state(label);
    *state.cli_store.write().unwrap() = vec![json!({"id": "claude", "displayName": "Claude", "installed": true,
        "executablePath": data.join("absent"), "kind": "cli", "availableModels": ["claude-sonnet-4-5"]})];
    let repo = super::super::git_silence_tests::git_project(&format!("{label}-repo")).await;
    let folder = repo.to_string_lossy().into_owned();
    let made = state.db.call(move |conn| {
        let new = crate::repo::NewSession {
            title: None,
            workspace_path: Some(folder.clone()),
            supervisor_agent_id: None,
            require_plan_approval: None,
        };
        crate::repo::create_session(conn, new, &folder, "claude")
    });
    let sid = made.await.unwrap()["id"].as_str().unwrap().to_string();
    (state, sid, data, repo)
}

/// A supervisor whose answer waits for `gate`.
async fn thinking() -> (Office, Arc<tokio::sync::Semaphore>) {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let mut answer = plan("claude");
    answer.gate = Some(gate.clone());
    (Office::new("api_boss", vec![answer]).await, gate)
}

/// Until the supervisor was asked for a plan: the planning is at work from then on until the gate opens.
async fn asked_for_a_plan(office: &Office) {
    let asked = async {
        while office.model.requests.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LIMIT, asked).await.expect("the supervisor is asked");
}

async fn planned(office: &Office, gate: &tokio::sync::Semaphore) {
    gate.add_permits(100);
    let over = async {
        while office.state.orchestrator.is_planning(&office.session) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LIMIT, over).await.expect("the planning ends");
}

/// The same record without anything at work: it does reset the session. Else the tests below would show nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_resets_a_session_nobody_works_in() {
    let (state, sid, data, _repo) = on_git("stop2e-entry-none").await;
    let record = put_down_stop(&data, &sid).await;
    assert_eq!(replay(&state, &sid, &record).await, ("EXECUTING".into(), "IDLE".into()));
    super::super::exit_confirm::clear_for_test(&state);
}

/// `unattended::start`: the click on "start now" says nothing new in the conversation; only the planning protects it.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_leaves_a_sentence_begun_by_a_click_alone() {
    let (office, gate) = thinking().await;
    let (state, sid) = (office.state.clone(), office.session.clone());
    let sid_db = sid.clone();
    let made = state.db.call(move |conn| {
        let said = store::add_message(conn, &sid_db, ("user", "定时任务·早会"), "USER_TEXT", GOAL)?;
        let source = super::super::scheduled_turn::source("sch_1", "早会").to_string();
        let old = crate::util::now_ms() - 60_000;
        conn.execute(
            "UPDATE messages SET source_json = ?1, timestamp = ?2 WHERE id = ?3",
            rusqlite::params![source, old, said["id"].as_str().unwrap()],
        )?;
        let card = store::add_message(conn, &sid_db, ("api_boss", "接口主控"), "PLAN_APPROVAL_CARD", "等你开始")?;
        let plan = json!({"planId": "plan_held", "status": "PENDING", "revisionCount": 0, "originMessageId": said["id"],
            "originalGoal": GOAL, "attachmentIds": [], "planMarkdown": "等你开始", "proposedTasks": [], "feedbackHistory": [],
            "heldTurn": {"supervisorId": "api_boss"}});
        let patch = store::MessagePatch { plan_payload: Some(plan), ..Default::default() };
        store::update_message(conn, card["id"].as_str().unwrap(), patch)
    });
    let card = made.await.unwrap().unwrap();
    assert!(store::is_held_turn(&card), "{card}");
    let record = put_down_stop(&state.data_dir, &sid).await;

    let click = json!({"planId": "plan_held", "messageId": card["id"], "revisionCount": 0});
    approve::approve_as(&state, &sid, &click, stopping::Caller::Sync).await.map_err(|e| e.message).unwrap();
    asked_for_a_plan(&office).await;
    assert_eq!(replay(&state, &sid, &record).await, same("PLANNING"));
    planned(&office, &gate).await;
    office.end().await;
}

/// `schedule::tick`: a task that is due posts its sentence and has it planned.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_leaves_a_scheduled_turn_alone() {
    let (office, gate) = thinking().await;
    let (state, sid) = (office.state.clone(), office.session.clone());
    let now = crate::util::now_ms();
    let task = crate::schedule::store::Schedule {
        id: "sch_due".into(),
        session_id: sid.clone(),
        name: "早会".into(),
        content: GOAL.into(),
        spec: crate::schedule::spec::Spec::parse(r#"{"kind":"daily","time":"09:00"}"#).unwrap(),
        enabled: true,
        missed: crate::schedule::model::Missed::Skip,
        grace_minutes: 60,
        next_run_at: now,
        last_run_at: None,
        cost_ack: Some(crate::schedule::store::CostAck { at: 5, agent: "api_boss".into() }),
        created_at: 5,
        updated_at: 6,
        supervisor: "api_boss".into(),
    };
    state.db.call(move |conn| Ok(crate::schedule::store::insert(conn, &task)?)).await.unwrap();
    let record = put_down_stop(&state.data_dir, &sid).await;
    // A task leaves a session alone that says it works; this one was found stale (`put_back_working_sessions`).
    let sid_db = sid.clone();
    state.db.call(move |conn| store::set_status(conn, &sid_db, "IDLE", None)).await.unwrap();

    let zone = Arc::new(crate::schedule::occurrence::HostZone);
    let moment = crate::schedule::tick::Moment { now, held: 0, wall: now, zone };
    let run = crate::schedule::tick::run_now(&state, "sch_due", &moment).await.unwrap();
    assert!(run.is_some());
    asked_for_a_plan(&office).await;
    assert_eq!(replay(&state, &sid, &record).await, same("PLANNING"));
    planned(&office, &gate).await;
    office.end().await;
}

/// `mention::start`, by `mention::dispatch`: held when its run is registered and no member was asked yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_leaves_a_named_member_alone() {
    let (state, sid, data, _repo) = on_git("stop2e-entry-mention").await;
    let record = put_down_stop(&data, &sid).await;
    const SAID: &str = "@claude 检查代码";
    let sid_db = sid.clone();
    let said = state.db.call(move |conn| store::add_message(conn, &sid_db, ("user", "指挥官"), "USER_TEXT", SAID)).await.unwrap();
    let sid_db = sid.clone();
    let session = state.db.call(move |conn| crate::repo::get_session(conn, &sid_db)).await.unwrap().unwrap();
    let agents = state.agents(Some("claude".into())).await.unwrap();
    let directive = super::super::intent::parse(&super::super::intent::Request { content: SAID, ..Default::default() }, &agents);
    assert_eq!(directive.target_agent_id.as_deref(), Some("claude"));
    let assessment = super::super::complexity::assess(&super::super::complexity::Input {
        text: &directive.clean_content,
        attachment_count: 0,
        attachment_total_bytes: 0,
        target_files_count: 0,
        skill_name: None,
        mode: Some(&directive.thinking_mode),
    });
    let pause = held(At::Begun);
    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(pause.clone());
    let st = state.clone();
    let id = said["id"].as_str().unwrap().to_string();
    let named = tokio::spawn(async move { mention::dispatch(&st, &session, &directive, &assessment, Vec::new(), &id).await });
    reached(&pause).await;
    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = None;
    assert_eq!(replay(&state, &sid, &record).await, same("EXECUTING"));
    assert!(stop_session(&state, &sid).await.unwrap().stopped, "nobody is asked any more");
    pause.go.notify_one();
    named.await.unwrap().unwrap();
    super::super::exit_confirm::clear_for_test(&state);
}

/// Has the plan card of `sid` approved by `approve::approve_as`, up to where the approval is stored and its run not
/// registered yet.
async fn approved_up_to_its_run(state: &Shared, sid: &str) -> (Arc<Pause>, tokio::task::JoinHandle<Result<(), String>>) {
    let (card, shown) = seed_pending_card(state, sid, "plan-entry").await;
    let sid_db = sid.to_string();
    // As the stale session was when the stop came.
    state.db.call(move |conn| store::set_status(conn, &sid_db, "EXECUTING", None)).await.unwrap();
    let pause = held(At::Approved);
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
    let click = json!({"planId": "plan-entry", "messageId": card, "revisionCount": 0, "shown": shown});
    let (st, sid) = (state.clone(), sid.to_string());
    let approval = tokio::spawn(async move { approve::approve_as(&st, &sid, &click, stopping::Caller::Sync).await.map_err(|e| e.message) });
    reached(&pause).await;
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
    (pause, approval)
}

/// `approve::approve_as`: only the stored run protects it, nothing is in memory yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_leaves_an_approval_alone() {
    let (state, sid, data, _repo) = on_git("stop2e-entry-approve").await;
    let record = put_down_stop(&data, &sid).await;
    let (pause, approval) = approved_up_to_its_run(&state, &sid).await;
    assert!(!state.orchestrator.registry().at_work(&sid));
    // The user's sentence of the card would protect it as well, were it newer than the click.
    let sid_db = sid.clone();
    let older = state.db.call(move |conn| Ok(conn.execute("UPDATE messages SET timestamp = 1 WHERE session_id = ?", [sid_db])?));
    older.await.unwrap();
    assert_eq!(replay(&state, &sid, &record).await, same("EXECUTING"));
    stop_session(&state, &sid).await.unwrap();
    pause.go.notify_one();
    assert!(approval.await.unwrap().unwrap_err().contains(stopping::NOT_STARTED));
    super::super::exit_confirm::clear_for_test(&state);
}

/// `recovery_ops::confirm`: "go on", held when it is stored and its run not registered yet. The replay leaves it alone; a
/// new stop that comes then is told by the answer only, and the run can be gone on with again.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_stop_leaves_a_run_gone_on_with_alone_and_a_new_one_is_answered() {
    let (state, sid, data, _repo) = on_git("stop2e-entry-recovery").await;
    let (pause, approval) = approved_up_to_its_run(&state, &sid).await;
    // As a kernel that ended here left it, before this version kept the card with the run.
    approval.abort();
    let _ = approval.await;
    drop(pause);
    const RUN: &str = "run_plan-entry";
    let cut_off = state.db.call(|conn| {
        let mut run = runs::get_run(conn, RUN)?.unwrap();
        run.as_object_mut().unwrap().remove(super::super::take_back::CARD_BEFORE);
        crate::repo::write_setting(conn, &runs::run_key(RUN), &run)?;
        conn.execute("UPDATE messages SET timestamp = 1", [])?;
        Ok(())
    });
    cut_off.await.unwrap();
    late::interrupt(&state, RUN.into()).await;
    let record = put_down_stop(&data, &sid).await;
    let run = state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap();
    assert_eq!(run["phase"], "INTERRUPTED");
    let told = system_events(&state, &sid).await;

    let roster = recovery::agents(&state, "claude").await;
    let preview = recovery::inspect(&state, &run, &roster, false).await.map_err(|e| e.message).unwrap().preview;
    let click = json!({"action": "resume", "revision": preview["revision"], "expectedSha": preview["expectedSha"],
        "idempotencyKey": "k1", "shown": preview["shown"]});
    let pause = held(At::GoingOn);
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
    let (st, sid_t) = (state.clone(), sid.clone());
    let going_on = tokio::spawn(async move { recovery_ops::confirm(&st, &sid_t, RUN, &click).await.map_err(|e| e.message) });
    reached(&pause).await;
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
    let sid_db = sid.clone();
    state.db.call(move |conn| store::set_status(conn, &sid_db, "EXECUTING", None)).await.unwrap();
    assert_eq!(replay(&state, &sid, &record).await, same("EXECUTING"));

    stop_session(&state, &sid).await.unwrap();
    pause.go.notify_one();
    let refused = going_on.await.unwrap().unwrap_err();
    assert!(refused.contains(stopping::NOT_STARTED), "{refused}");
    assert_eq!(system_events(&state, &sid).await, told, "the answer says it, the conversation does not");
    let run = state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap();
    assert_eq!((&run["phase"], runs::truthy(&run["cancelled"])), (&json!("INTERRUPTED"), false));
    super::super::exit_confirm::clear_for_test(&state);
}

async fn system_events(state: &Shared, sid: &str) -> Vec<Value> {
    let sid = sid.to_string();
    let all = state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
    all.into_iter().filter(|m| m["type"] == "SYSTEM_EVENT").map(|m| m["content"].clone()).collect()
}
