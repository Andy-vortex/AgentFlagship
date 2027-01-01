//! ACCSTOP2E: the independent check of the fifth round of the stop line. Every start goes through its real entry
//! (`chat::orchestrate`, `approve::approve_as`); it is held where a pause of the tests says
//! that it is, and what is compared is what is stored. Nothing here is a matter of time.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::plan_gate_fixture_tests::{GOAL, Office, plan};
use super::super::wrap_up::{At, Pause};
use super::super::{approve, chat, late, plan_revise, plans, runs, stopping, store, take_back};
use super::stop2e_tests::seed_pending_card;
use super::*;

const LIMIT: Duration = Duration::from_secs(60);
const PLAN: &str = "plan-acc2e";
const RUN: &str = "run_plan-acc2e";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Database {
    Free,
    /// Taken from the moment of the stop until the start has been refused.
    Busy,
    /// The same, and the kernel ends before it is free again.
    Restart,
}

/// `value` without what differs from run to run: ids, times, folders, commits.
fn same_words(value: &Value) -> Value {
    static VARIES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\b(msg|plan|run|sess|session|thr|tel|call)_[0-9A-Za-z_-]+|\b[0-9a-f]{40}\b|\b[0-9a-f]{8}-[0-9a-f-]{27}\b|\b1[0-9]{12}\b",
        )
        .unwrap()
    });
    match value {
        Value::Object(map) => map
            .iter()
            .filter(|(key, _)| {
                ![
                    "timestamp",
                    "id",
                    "createdAt",
                    "updatedAt",
                    "workspaceKey",
                    "workspace",
                    "repository",
                    "calls",
                    "planningInfo",
                    "revision",
                ]
                .contains(&key.as_str())
            })
            .map(|(key, value)| (key.clone(), same_words(value)))
            .collect(),
        Value::Array(list) => list.iter().map(same_words).collect(),
        Value::String(text) => json!(VARIES.replace_all(text, "<$1>")),
        Value::Number(n) if n.as_i64().is_some_and(|n| n > 1_000_000_000_000) => json!("<time>"),
        other => other.clone(),
    }
}

/// Everything that is stored of a session: its messages with their cards, its runs, its status and progress.
#[derive(Debug, PartialEq)]
struct Stored {
    messages: Vec<Value>,
    runs: Vec<Value>,
    status: String,
    progress: Value,
}

async fn stored(state: &Shared, sid: &str) -> Stored {
    let sid = sid.to_string();
    let read = state.db.call(move |conn| {
        let session = crate::repo::get_session(conn, &sid)?.unwrap();
        Ok(Stored {
            messages: crate::repo::list_messages(conn, &sid)?.iter().map(same_words).collect(),
            runs: crate::repo::list_managed_runs(conn, Some(&sid))?.iter().map(same_words).collect(),
            status: session["planStatus"].as_str().unwrap().into(),
            progress: session["progress"].clone(),
        })
    });
    read.await.unwrap()
}

impl Stored {
    fn told(&self) -> Vec<&str> {
        self.messages.iter().filter(|m| m["type"] == "SYSTEM_EVENT").map(|m| m["content"].as_str().unwrap()).collect()
    }

    fn card(&self) -> &Value {
        &self.messages.iter().find(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap()["planPayload"]
    }
}

fn stop_path(state: &Shared, sid: &str) -> std::path::PathBuf {
    late::file_named(&state.data_dir, &format!("stop:{sid}"))
}

/// Until the stop file of the session is dealt with by `later`.
async fn replayed(state: &Shared, sid: &str) {
    let path = stop_path(state, sid);
    let gone = async {
        while path.exists() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(LIMIT, gone).await.expect("the record is stored once the database lets it");
}

/// Another program that can take the write lock at once. This kernel does not wait for it by itself.
async fn other_program(state: &Shared) -> rusqlite::Connection {
    state.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
    crate::db::open_database(&state.data_dir).unwrap().conn
}

fn take(other: &rusqlite::Connection) {
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
}

fn let_go(other: &rusqlite::Connection) {
    other.execute_batch("COMMIT").unwrap();
}

/// The kernel ends while the database is still taken, and the next one starts when it is free: what `main` does then
/// before anybody can ask for anything.
async fn started_anew(state: &Shared, other: &rusqlite::Connection) -> Shared {
    state.orchestrator.shut_down();
    super::super::exit_confirm::clear_for_test(state);
    state.db.close();
    let_go(other);
    let next = super::super::exit_confirm::test_state_in(&state.data_dir, crate::pty::PtyManager::new);
    *next.cli_store.write().unwrap() = state.cli_store.read().unwrap().clone();
    let waiting = late::at_start(&next.data_dir, &next.db).await.unwrap();
    let left = waiting.runs_left().to_vec();
    assert!(left.is_empty());
    next.db.call(move |conn| runs::put_back_working_sessions(conn, |id| !left.iter().any(|run| run == id))).await.unwrap();
    next
}

/// Where a start is held while the stop comes. An event does not hold it: the start goes on at once, and as long as the
/// database answers fast enough it is registered before whoever waits for the event has had a turn.
#[derive(Clone, Copy, Debug)]
enum Held {
    /// About to be registered: the stop comes before it, and it is no run.
    Registers,
    /// Registered and recorded, without a task yet: the stop reaches a run.
    Recorded,
}

/// Holds the next start in the session at `held`: told when it is there, and what lets it go on.
fn hold_start(sid: &str, held: Held) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
    let (there, arrived) = tokio::sync::oneshot::channel();
    let (go, goes) = tokio::sync::oneshot::channel();
    let at = match held {
        Held::Registers => "dispatch_registers",
        Held::Recorded => "dispatch_recorded",
    };
    super::super::mention::test_hook::arm(&format!("{at}:{sid}"), move |_| async move {
        there.send(()).unwrap();
        goes.await.unwrap();
    });
    (arrived, go)
}

/// `content` goes through `chat::orchestrate` up to `held`; there the database is taken, if it is to be, and the user
/// stops the session. What the start and the stop came to.
async fn stopped_at(
    state: &Shared,
    sid: &str,
    content: &str,
    held: Held,
    other: Option<&rusqlite::Connection>,
) -> (Result<(), String>, Halted) {
    let (sid_db, text) = (sid.to_string(), content.to_string());
    let said = state.db.call(move |conn| store::add_message(conn, &sid_db, ("user", "指挥官"), "USER_TEXT", &text)).await.unwrap();
    let asked = stopping::Asked::now(state, sid);
    let request = plans::UserRequest { content: content.into(), ..Default::default() };
    let (arrived, go) = hold_start(sid, held);
    let start = stopping::on_behalf(asked, chat::orchestrate(state, sid, request, vec![], said["id"].as_str().unwrap()));
    let stop = async {
        arrived.await.unwrap();
        if let Some(other) = other {
            take(other);
        }
        let halted = stop_session(state, sid).await.unwrap();
        go.send(()).unwrap();
        halted
    };
    tokio::time::timeout(LIMIT, async { tokio::join!(start, stop) }).await.expect("the start comes to its end")
}

/// What a start of a background entry leaves when a stop comes before it is registered.
async fn overtaken(state: &Shared, sid: &str, content: &str, database: Database) -> Stored {
    let other = other_program(state).await;
    let (ended, halted) = stopped_at(state, sid, content, Held::Registers, (database != Database::Free).then_some(&other)).await;
    assert_eq!(ended, Err(stopping::NOT_STARTED.to_string()));
    assert!(!halted.stopped && halted.late.is_empty(), "{halted:?}");
    match database {
        Database::Free => stored(state, sid).await,
        Database::Busy => {
            let_go(&other);
            replayed(state, sid).await;
            stored(state, sid).await
        }
        Database::Restart => {
            let next = started_anew(state, &other).await;
            let seen = stored(&next, sid).await;
            next.db.close();
            seen
        }
    }
}

/// A session led by the stub provider, on a Git project of its own, whose plans start by themselves.
async fn starts_by_itself() -> (Office, crate::util::TestDir) {
    let office = Office::new("api_boss", vec![plan("codex")]).await;
    let repo = super::super::git_silence_tests::git_project("acc2e-auto-repo").await;
    let (sid, folder) = (office.session.clone(), repo.to_string_lossy().into_owned());
    let set = office.state.db.call(move |conn| {
        Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0, workspace_path = ?2 WHERE id = ?1", [sid, folder])?)
    });
    set.await.unwrap();
    (office, repo)
}

const NAMED: &str = "@claude 检查一下说明";

/// `before`: what the session said before the member was named.
async fn mention(before: &'static str, database: Database) -> Stored {
    let (fixture, _repo) = on_git("acc2e-mention").await;
    let (state, sid) = (fixture.0.clone(), fixture.1.clone());
    let sid_db = sid.clone();
    state.db.call(move |conn| store::set_status(conn, &sid_db, before, Some(0.0))).await.unwrap();
    let seen = overtaken(&state, &sid, NAMED, database).await;
    super::super::exit_confirm::clear_for_test(&state);
    seen
}

/// Question 1: `@member`, from `chat::orchestrate` on, overtaken right before its run is registered.
#[tokio::test]
async fn acc2e_q1_mention_by_its_real_entry_ends_the_same_with_a_busy_and_a_restarted_database() {
    for before in ["IDLE", "COMPLETED"] {
        let free = mention(before, Database::Free).await;
        assert_eq!((free.told(), free.runs.len(), free.status.as_str()), (vec![stopping::NOT_STARTED], 0, "IDLE"), "{before}");
        for database in [Database::Busy, Database::Restart] {
            assert_eq!(mention(before, database).await, free, "{before} {database:?}");
        }
    }
}

type OnGit = (Shared, String, crate::util::TestDir);

/// A session on a Git project of its own, with one member nobody can start.
async fn on_git(label: &str) -> (OnGit, crate::util::TestDir) {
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
    ((state, sid, data), repo)
}

fn held(at: At) -> Arc<Pause> {
    Arc::new(Pause { at, reached: Default::default(), go: Default::default() })
}

type Click = tokio::task::JoinHandle<Result<(), String>>;

/// The digest the card shows now; a card that does not wait shows none.
async fn shown(state: &Shared, sid: &str, plan: &str, card: &str) -> Value {
    let shows = super::super::shown::plan_card(state, sid, plan, Some(card), &Value::Null).await;
    shows.map_or(Value::Null, |shows| shows["digest"].clone())
}

/// An approval of the card, up to where it is stored and its run not registered yet.
async fn approved(state: &Shared, sid: &str, plan: &'static str, card: &str, caller: stopping::Caller) -> (Arc<Pause>, Click) {
    let click = json!({"planId": plan, "messageId": card, "revisionCount": 0, "shown": shown(state, sid, plan, card).await});
    let pause = held(At::Approved);
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = Some(pause.clone());
    let (st, sid) = (state.clone(), sid.to_string());
    let approval = tokio::spawn(async move { approve::approve_as(&st, &sid, &click, caller).await.map_err(|e| e.message) });
    tokio::time::timeout(LIMIT, pause.reached.notified()).await.expect("the approval is stored");
    *state.orchestrator.registry().verdicts.pause.lock().unwrap() = None;
    (pause, approval)
}

async fn click_on(state: &Shared, sid: &str, plan: &str, card: &str) -> Result<(), String> {
    let click = json!({"planId": plan, "messageId": card, "revisionCount": 0, "shown": shown(state, sid, plan, card).await});
    approve::approve_as(state, sid, &click, stopping::Caller::Sync).await.map_err(|e| e.message)
}

fn kept_files(state: &Shared) -> usize {
    std::fs::read_dir(state.data_dir.join("late-verdicts")).into_iter().flatten().flatten().count()
}

/// "确认方案" typed and overtaken before its approval is recorded.
async fn typed_before_record(state: &Shared, sid: &str) {
    let asked = stopping::Asked::now(state, sid);
    stop_session(state, sid).await.unwrap();
    let card = {
        let sid = sid.to_string();
        state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap().into_iter().find(store::is_pending_card).unwrap()
    };
    let digest = shown(state, sid, PLAN, card["id"].as_str().unwrap()).await;
    let request = plans::UserRequest { content: "确认方案".into(), shown: digest.as_str().map(str::to_string), ..Default::default() };
    let refused = stopping::on_behalf(asked, chat::orchestrate(state, sid, request, vec![], "msg-typed")).await;
    assert_eq!(refused, Err(stopping::NOT_STARTED.to_string()));
}

/// Question 3: two confirmations while the database is taken are told twice, one confirmation once, however often what
/// was put down is stored; and the file holds each start once.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q3_each_confirmation_is_told_once_however_often_it_is_replayed() {
    let mut ends = Vec::new();
    for busy in [false, true] {
        let ((state, sid, _data), _repo) = on_git("acc2e-q3").await;
        seed_pending_card(&state, &sid, PLAN).await;
        let other = other_program(&state).await;
        if busy {
            take(&other);
        }
        typed_before_record(&state, &sid).await;
        typed_before_record(&state, &sid).await;
        if busy {
            let record: late::Record = serde_json::from_slice(&std::fs::read(stop_path(&state, &sid)).unwrap()).unwrap();
            let late::Record::Stop { clicks, runs, not_started, .. } = &record else { panic!("{record:?}") };
            assert_eq!((clicks.len(), runs.len(), not_started.len()), (2, 0, 2), "{record:?}");
            assert_ne!(clicks[0].message["id"], clicks[1].message["id"]);
            let_go(&other);
            replayed(&state, &sid).await;
            for _ in 0..2 {
                let (record, st) = (record.clone(), state.clone());
                let put = state.db.call(move |conn| late::put_live(conn, &record, &st)).await.unwrap();
                assert_eq!(put, late::Put::default());
            }
        }
        ends.push(stored(&state, &sid).await);
        super::super::exit_confirm::clear_for_test(&state);
    }
    assert_eq!(ends[0].told(), [stopping::NOT_STARTED; 2]);
    assert_eq!(ends[1], ends[0]);
}

/// Has a typed confirmation overtaken after its approval was recorded, with the database taken, and gives back what was
/// put down. That kernel is gone; the next one has not dealt with the file yet.
async fn put_down_after_record(label: &str) -> (Shared, String, String, OnGit, crate::util::TestDir) {
    let ((state, sid, data), repo) = on_git(label).await;
    let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
    let other = other_program(&state).await;
    let (pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Background).await;
    take(&other);
    stop_session(&state, &sid).await.unwrap();
    pause.go.notify_one();
    assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()));
    state.orchestrator.shut_down();
    super::super::exit_confirm::clear_for_test(&state);
    state.db.close();
    let_go(&other);
    let next = super::super::exit_confirm::test_state_in(&data, crate::pty::PtyManager::new);
    *next.cli_store.write().unwrap() = state.cli_store.read().unwrap().clone();
    (next, sid.clone(), card, (state, sid, data), repo)
}

/// Question 4: the same card is approved again by its real entry while the record of the start before it still waits.
/// Its run has the same id, and the record would end it: the approval is refused until the record is stored.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q4_no_run_of_the_same_card_begins_before_the_record_is_stored() {
    let (state, sid, card, _old, _repo) = put_down_after_record("acc2e-q4").await;
    let path = stop_path(&state, &sid);
    let record: late::Record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    // The click that finds the approval left behind puts the card back; the next one is a new yes.
    assert!(click_on(&state, &sid, PLAN, &card).await.unwrap_err().starts_with("上次批准之后没能开始"));
    let refused = click_on(&state, &sid, PLAN, &card).await.unwrap_err();
    assert!(refused.starts_with("上一次批准留下的记录还没有存好"), "{refused}");
    // Stored, and the file outlived it: the next yes takes it away, and begins.
    let first = record.clone();
    state.db.call(move |conn| late::put(conn, &first)).await.unwrap();
    assert_eq!(stored(&state, &sid).await.told(), [stopping::NOT_STARTED]);
    let (_pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Sync).await;
    assert!(!path.exists());
    let before = stored(&state, &sid).await;
    assert_eq!((before.card()["status"].as_str(), before.runs[0]["phase"].as_str()), (Some("APPROVED"), Some("PREPARING")));
    state.db.call(move |conn| late::put(conn, &record)).await.unwrap();
    assert_eq!(stored(&state, &sid).await, before, "a replay does nothing to it");
    approval.abort();
    super::super::exit_confirm::clear_for_test(&state);
}

/// Question 4, `Unstarted.card`: what was put down for a card that waited says nothing on it once it was dealt with.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q4_a_card_that_was_dealt_with_meanwhile_is_left_alone() {
    for change in ["revised", "approved", "cancelled", "put back for another reason"] {
        let ((state, sid, _data), _repo) = on_git("acc2e-q4-card").await;
        let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
        let other = other_program(&state).await;
        take(&other);
        typed_before_record(&state, &sid).await;
        let record: late::Record = serde_json::from_slice(&std::fs::read(stop_path(&state, &sid)).unwrap()).unwrap();
        state.orchestrator.shut_down();
        super::super::exit_confirm::clear_for_test(&state);
        state.db.close();
        let_go(&other);
        let next = super::super::exit_confirm::test_state_in(&state.data_dir, crate::pty::PtyManager::new);
        *next.cli_store.write().unwrap() = state.cli_store.read().unwrap().clone();
        let mut approval = None;
        match change {
            "approved" => approval = Some(approved(&next, &sid, PLAN, &card, stopping::Caller::Sync).await),
            "cancelled" => {
                let request = plan_revise::CardRequest { plan_id: PLAN.into(), message_id: Some(card.clone()), text: None };
                plan_revise::cancel(&next, &sid, request).await.unwrap();
            }
            "put back for another reason" => {
                let cid = card.clone();
                let put_back = next.db.call(move |conn| {
                    let mut plan = crate::repo::get_message(conn, &cid)?.unwrap()["planPayload"].clone();
                    plan[take_back::NOT_BEGUN] = json!({"why": "项目换了分支。"});
                    store::update_message(conn, &cid, store::MessagePatch { plan_payload: Some(plan), ..Default::default() })
                });
                put_back.await.unwrap();
            }
            _ => {
                let cid = card.clone();
                let revised = next.db.call(move |conn| {
                    let mut plan = crate::repo::get_message(conn, &cid)?.unwrap()["planPayload"].clone();
                    plan["revisionCount"] = json!(1);
                    store::update_message(conn, &cid, store::MessagePatch { plan_payload: Some(plan), ..Default::default() })
                });
                revised.await.unwrap();
            }
        }
        let before = stored(&next, &sid).await;
        let put = next.db.call(move |conn| late::put(conn, &record)).await.unwrap();
        assert_ne!(put, late::Put::default(), "{change}: it is told");
        let after = stored(&next, &sid).await;
        assert_eq!(after.card(), before.card(), "{change}");
        assert_eq!((&after.runs, &after.status), (&before.runs, &before.status), "{change}");
        assert_eq!(after.told().len(), before.told().len() + 1, "{change}: {:?}", after.told());
        if let Some((_pause, approval)) = approval {
            approval.abort();
        }
        super::super::exit_confirm::clear_for_test(&next);
    }
}

/// Question 4, `Unstarted.run_id`: a run that is not there, one that has an end, and one that is at work.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q4_a_run_that_has_an_end_keeps_it() {
    for (label, run) in [
        ("none", Value::Null),
        ("merged", json!({"phase": "PUBLISHED", "settled": true, "summary": "合入了", "threadIds": []})),
        ("ended", json!({"phase": "INTERRUPTED", "settled": true, "summary": "没有开始", "threadIds": []})),
    ] {
        let ((state, sid, _data), _repo) = on_git("acc2e-q4-run").await;
        if !run.is_null() {
            let mut run = run.clone();
            run["sessionId"] = json!(sid);
            state.db.call(move |conn| runs::save_run(conn, "run-acc2e", &run)).await.unwrap();
        }
        let before = stored(&state, &sid).await;
        assert!(stopping::tell_run_not_started(&state, &sid, "run-acc2e", None).await);
        let after = stored(&state, &sid).await;
        assert_eq!((&after.runs, &after.status, after.told()), (&before.runs, &before.status, vec![stopping::NOT_STARTED]), "{label}");
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Question 5: the notice, the run and the card are stored together. The database refuses one of them in the middle.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q5_the_notice_the_run_and_the_card_are_stored_together_or_not_at_all() {
    for (what, refuse) in [
        ("the notice", "BEFORE INSERT ON messages WHEN NEW.id LIKE 'msg_not_started_%'"),
        ("the card", "BEFORE UPDATE ON messages WHEN NEW.plan_payload_json LIKE '%notBegun%'"),
        ("the run", "BEFORE INSERT ON app_settings WHEN NEW.value_json LIKE '%INTERRUPTED%'"),
        ("the session", "BEFORE UPDATE ON sessions"),
    ] {
        let ((state, sid, _data), _repo) = on_git("acc2e-q5").await;
        let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
        let (pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Background).await;
        let mut events = state.hub.tap_for_test();
        let before = stored(&state, &sid).await;
        let trigger = format!("CREATE TRIGGER acc2e {refuse} BEGIN SELECT RAISE(ABORT, 'acc2e'); END");
        state.db.call(move |conn| Ok(conn.execute_batch(&trigger)?)).await.unwrap();
        stop_session(&state, &sid).await.unwrap();
        pause.go.notify_one();
        assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()), "{what}");
        assert_eq!(stored(&state, &sid).await, before, "{what}: all or nothing");
        assert!(stop_path(&state, &sid).exists(), "{what}: it is kept");
        let told = |events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>| {
            let all: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok()).collect();
            all.into_iter().filter(|e| e["type"] == "MESSAGE_ADDED" || e["message"]["planPayload"]["notBegun"].is_object()).count()
        };
        assert_eq!(told(&mut events), 0, "{what}: nobody is told what is not stored");
        state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER acc2e")?)).await.unwrap();
        replayed(&state, &sid).await;
        let after = stored(&state, &sid).await;
        assert_eq!((after.told(), after.card()["status"].as_str()), (vec![stopping::NOT_STARTED], Some("PENDING")), "{what}");
        assert_eq!((after.runs[0]["phase"].as_str(), after.status.as_str()), (Some("INTERRUPTED"), "AWAITING_PLAN_APPROVAL"), "{what}");
        super::super::exit_confirm::clear_for_test(&state);
    }
}

/// Question 6: a click that stops nothing, then one that stops a run and overtakes a confirmation, all in one file.
async fn merged(database: Database, before_record: bool) -> Stored {
    let ((state, sid, _data), _repo) = on_git("acc2e-q6").await;
    let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
    let other = other_program(&state).await;
    let start = if before_record { None } else { Some(approved(&state, &sid, PLAN, &card, stopping::Caller::Background).await) };
    if database != Database::Free {
        take(&other);
    }
    // The click that stops nothing, as `stop_session` puts it down for a session that says it works.
    let silent = late::Click::silent_idle(&sid, crate::util::now_ms());
    assert_eq!(late::stop(&state, &sid, vec![silent], vec![]).await, database == Database::Free);
    let _working = insert_open_run_for_test(&state, &sid, "run-at-work");
    match start {
        None => typed_before_record(&state, &sid).await,
        Some((pause, approval)) => {
            assert!(stop_session(&state, &sid).await.unwrap().stopped);
            pause.go.notify_one();
            assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()));
        }
    }
    let seen = match database {
        Database::Free => stored(&state, &sid).await,
        Database::Busy => {
            let_go(&other);
            replayed(&state, &sid).await;
            stored(&state, &sid).await
        }
        Database::Restart => {
            let next = started_anew(&state, &other).await;
            let seen = stored(&next, &sid).await;
            next.db.close();
            return seen;
        }
    };
    super::super::exit_confirm::clear_for_test(&state);
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q6_a_silent_click_a_stopped_run_and_an_overtaken_start_in_one_file() {
    for before_record in [true, false] {
        let free = merged(Database::Free, before_record).await;
        assert_eq!(free.told(), [STOPPED, stopping::NOT_STARTED], "{before_record}");
        assert_eq!(free.card()["status"], "PENDING");
        for database in [Database::Busy, Database::Restart] {
            assert_eq!(merged(database, before_record).await, free, "{database:?} before_record={before_record}");
        }
    }
}

/// The other side of question 1: the stop comes right after the run is registered and recorded, and the database is taken
/// then, so that no task of it can be stored. It is the stop of a run: the conversation has the click and what became of
/// the run, as after any other, never that the stop came before the start; and the start itself says why it failed.
#[tokio::test]
async fn acc2e_q1_a_stop_right_after_the_registration_stops_a_run_also_when_its_tasks_cannot_be_stored() {
    for by_itself in [true, false] {
        let (office, named, _repo);
        let (state, sid, content, why) = if by_itself {
            (office, _repo) = starts_by_itself().await;
            (&office.state, office.session.as_str(), GOAL, "方案没有开始，也没有派工：保存任务时出错")
        } else {
            (named, _repo) = on_git("acc2e-registered").await;
            (&named.0, named.1.as_str(), NAMED, "保存任务时出错")
        };
        let other = other_program(state).await;
        let (ended, halted) = stopped_at(state, sid, content, Held::Recorded, Some(&other)).await;
        assert_eq!(ended, Err(why.to_string()), "{by_itself}");
        assert!(halted.stopped && halted.late.is_empty() && !halted.stored, "{by_itself}: {halted:?}");
        let taken = stored(state, sid).await;
        assert_eq!((taken.told(), taken.runs[0]["phase"].as_str()), (vec![], Some("PREPARING")), "{by_itself}: nothing is stored yet");

        let_go(&other);
        replayed(state, sid).await;
        // The run is given its end after the record of the stop is stored.
        let over = async {
            loop {
                let seen = stored(state, sid).await;
                if seen.runs[0]["phase"] != "PREPARING" {
                    return seen;
                }
                tokio::task::yield_now().await;
            }
        };
        let seen = tokio::time::timeout(LIMIT, over).await.expect("the run has an end");
        const KEPT: &str = "本轮执行已取消，已保留现场。";
        assert_eq!((seen.told(), seen.status.as_str()), (vec![STOPPED, KEPT], "IDLE"), "{by_itself}");
        assert_eq!(seen.runs.len(), 1, "{by_itself}");
        let run = &seen.runs[0];
        assert_eq!((&run["phase"], &run["cancelled"], &run["summary"]), (&json!("INTERRUPTED"), &json!(true), &json!(KEPT)), "{run}");
        assert_eq!(run["threadIds"], json!([]), "nobody was sent to work: {run}");
        let id = sid.to_string();
        let run = state.db.call(move |conn| Ok(crate::repo::list_managed_runs(conn, Some(&id))?.remove(0))).await.unwrap();
        assert!(!super::super::recovery::visible(state, &run), "nothing is offered for it: {run}");
        assert!(!state.orchestrator.registry().at_work(sid) && !state.orchestrator.is_planning(sid), "{by_itself}");
        super::super::exit_confirm::clear_for_test(state);
    }
}

/// What gets a session that is left in "planning" out of it: a click on "stop", or whatever is planned next.
#[tokio::test]
async fn acc2e_q1_a_session_left_in_planning_is_put_back_by_a_click_or_the_next_planning() {
    for by_click in [true, false] {
        let (office, _repo) = starts_by_itself().await;
        let (state, sid) = (&office.state, office.session.as_str());
        overtaken(state, sid, GOAL, Database::Busy).await;
        assert!(!state.orchestrator.registry().at_work(sid) && !state.orchestrator.is_planning(sid));
        if by_click {
            assert!(!stop_session(state, sid).await.unwrap().stopped);
        } else {
            super::super::planning::UnderWay::begin(state, sid).over().await;
        }
        let seen = stored(state, sid).await;
        assert_eq!((seen.status.as_str(), seen.told()), ("IDLE", vec![stopping::NOT_STARTED]), "{by_click}");
        super::super::exit_confirm::clear_for_test(state);
    }
}

/// Were `late::interrupt` called for a start that never began too: the one time its run has no end then is when its
/// card is approved again, and that approval has the run's turn until the run is registered.
#[tokio::test]
async fn acc2e_an_interrupt_waits_for_the_approval_that_begins_the_run_again() {
    let ((state, sid, _data), _repo) = on_git("acc2e-interrupt").await;
    let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
    let (pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Background).await;
    stop_session(&state, &sid).await.unwrap();
    pause.go.notify_one();
    assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()));
    let ended = stored(&state, &sid).await;
    late::interrupt(&state, RUN.into()).await;
    assert_eq!(stored(&state, &sid).await, ended, "it has its end");
    let (_pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Sync).await;
    let begun = stored(&state, &sid).await;
    assert_eq!(begun.runs[0]["phase"], "PREPARING");
    let mut late_one = Box::pin(late::interrupt(&state, RUN.into()));
    for _ in 0..50 {
        let waits = std::future::poll_fn(|cx| std::task::Poll::Ready(late_one.as_mut().poll(cx).is_pending())).await;
        assert!(waits, "the approval has the turn");
        tokio::task::yield_now().await;
    }
    assert_eq!(stored(&state, &sid).await, begun);
    drop(late_one);
    approval.abort();
    super::super::exit_confirm::clear_for_test(&state);
}

/// Question 1: the button, on a project that is on a branch, with the database free, and taken where nothing is stored.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q1_a_button_approval_that_is_overtaken_answers_and_adds_no_message() {
    // Before the approval is recorded: nothing is stored either way.
    for busy in [false, true] {
        let ((state, sid, _data), _repo) = on_git("acc2e-q1-216").await;
        let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
        let before = stored(&state, &sid).await;
        let click = json!({"planId": PLAN, "messageId": card, "revisionCount": 0, "shown": shown(&state, &sid, PLAN, &card).await});
        let asked = stopping::Asked::now(&state, &sid);
        let other = other_program(&state).await;
        if busy {
            take(&other);
        }
        stop_session(&state, &sid).await.unwrap();
        let told = stopping::on_behalf(asked, approve::approve_as(&state, &sid, &click, stopping::Caller::Sync)).await;
        assert_eq!(told.map_err(|e| e.message), Err(stopping::NOT_STARTED.into()), "busy={busy}");
        if busy {
            let_go(&other);
        }
        assert_eq!((stored(&state, &sid).await, kept_files(&state)), (before, 0), "busy={busy}");
        super::super::exit_confirm::clear_for_test(&state);
    }
    // After it: the card and the run are put back, and the answer says so.
    let ((state, sid, _data), _repo) = on_git("acc2e-q1-224").await;
    let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
    let (pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Sync).await;
    stop_session(&state, &sid).await.unwrap();
    pause.go.notify_one();
    let told = approval.await.unwrap().unwrap_err();
    assert!(told.contains("这次批准没有用掉，方案回到了待批准"), "{told}");
    let seen = stored(&state, &sid).await;
    let run = &seen.runs[0];
    assert_eq!((&run["phase"], &run["cancelled"], &run["settled"]), (&json!("INTERRUPTED"), &json!(true), &json!(true)));
    assert_eq!((seen.card()["status"].as_str(), seen.status.as_str(), seen.told().len()), (Some("PENDING"), "AWAITING_PLAN_APPROVAL", 0));
    super::super::exit_confirm::clear_for_test(&state);
}

/// The start of `RUN` recorded for the card of a project is overtaken: what the card says of where the project is.
async fn told_on_card(state: &Shared, sid: &str, card: &str) -> (Value, Value) {
    let (pause, approval) = approved(state, sid, PLAN, card, stopping::Caller::Background).await;
    let run = state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap();
    stop_session(state, sid).await.unwrap();
    pause.go.notify_one();
    assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()));
    let id = card.to_string();
    let card = state.db.call(move |conn| crate::repo::get_message(conn, &id)).await.unwrap().unwrap();
    assert_eq!(card["planPayload"]["status"], "PENDING");
    (card["planPayload"][take_back::NOT_BEGUN].clone(), run)
}

/// Question 10: a Git project's card names the branch and the commit though the user approved it, and a local
/// folder's names neither: those would be of the program's own copy.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q10_the_card_says_where_a_git_project_is_and_nothing_of_the_copy_of_a_local_folder() {
    let ((state, sid, _data), repo) = on_git("acc2e-q10").await;
    let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
    let (told, run) = told_on_card(&state, &sid, &card).await;
    let head = super::super::local_run_tests::git(&repo, &["rev-parse", "HEAD"]).await;
    assert_eq!(told, json!({"why": stopping::NOT_STARTED, "branch": "main", "commit": head}));
    assert!(run["userApproved"].is_null() && run["targetKind"] != "localFolder", "{run}");
    super::super::exit_confirm::clear_for_test(&state);

    let f = super::super::local_run_tests::Fixture::new("acc2e-q10-local").await;
    f.card(PLAN, json!({})).await;
    let (told, run) = told_on_card(&f.state, &f.session, &format!("msg_{PLAN}")).await;
    assert_eq!(told, json!({"why": stopping::NOT_STARTED}));
    assert_eq!((&run["userApproved"], &run["targetKind"]), (&json!(true), &json!("localFolder")));
    assert_eq!(run["originalSha"], json!(f.head().await), "the run itself knows the copy's commit");
    f.end().await;
}

/// Question 10: a run of a local folder nobody approved begins by itself. It has no card, and its plan says nothing.
#[tokio::test]
async fn acc2e_q10_a_local_folder_that_starts_by_itself_shows_nothing_of_the_copy() {
    let f = super::super::local_run_tests::Fixture::new("acc2e-q10-auto").await;
    let (state, sid) = (f.state.clone(), f.session.clone());
    let sid_db = sid.clone();
    let set = state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid_db])?));
    set.await.unwrap();
    let asked = stopping::Asked::now(&state, &sid);
    let (arrived, go) = hold_start(&sid, Held::Registers);
    let start = stopping::on_behalf(asked, plans::propose(&state, super::super::local_run_tests::proposal(&f)));
    let stop = async {
        arrived.await.unwrap();
        stop_session(&state, &sid).await.unwrap();
        go.send(()).unwrap();
    };
    let (ended, _) = tokio::time::timeout(LIMIT, async { tokio::join!(start, stop) }).await.expect("the start is refused");
    assert_eq!(ended, Err(stopping::NOT_STARTED.to_string()));
    let (runs, messages) = {
        let sid = sid.clone();
        let read = move |conn: &mut rusqlite::Connection| {
            Ok((crate::repo::list_managed_runs(conn, Some(&sid))?, crate::repo::list_messages(conn, &sid)?))
        };
        state.db.call(read).await.unwrap()
    };
    let run = &runs[0];
    assert_eq!((&run["targetKind"], &run["phase"]), (&json!("localFolder"), &json!("INTERRUPTED")), "{run}");
    assert!(run["userApproved"].is_null() && run[take_back::CARD_BEFORE].is_null() && run["originalSha"].is_string(), "{run}");
    let head = f.head().await;
    assert!(messages.iter().all(|m| m["planPayload"][take_back::NOT_BEGUN].is_null()), "{messages:?}");
    assert!(!json!(messages).to_string().contains(&head), "{messages:?}");
    f.end().await;
}

/// The clients hear of the card as changed, never as new, and the supervisor waits for the user again: at once, and
/// when the database was taken.
#[tokio::test(flavor = "multi_thread")]
async fn acc2e_q1_the_card_is_told_as_changed_and_its_supervisor_waits_again() {
    for busy in [false, true] {
        let ((state, sid, _data), _repo) = on_git("acc2e-told").await;
        let (card, _) = seed_pending_card(&state, &sid, PLAN).await;
        let other = other_program(&state).await;
        let (pause, approval) = approved(&state, &sid, PLAN, &card, stopping::Caller::Background).await;
        let mut events = state.hub.tap_for_test();
        if busy {
            take(&other);
        }
        stop_session(&state, &sid).await.unwrap();
        pause.go.notify_one();
        assert_eq!(approval.await.unwrap(), Err(stopping::NOT_STARTED.into()));
        if busy {
            let_go(&other);
        }
        // The session is the last that is told of a stop.
        let mut told = Vec::new();
        let last = async {
            loop {
                let event = events.recv().await.unwrap();
                if event["type"] == "SESSION_UPDATED" {
                    break;
                }
                told.push(event);
            }
        };
        tokio::time::timeout(LIMIT, last).await.expect("the session is told");
        let of_card: Vec<&Value> = told.iter().filter(|e| e["message"]["id"] == card.as_str()).map(|e| &e["type"]).collect();
        // The first is the approval itself.
        assert_eq!(of_card, ["MESSAGE_UPDATED", "MESSAGE_UPDATED"], "busy={busy}: {told:?}");
        let agents = state.agents(None).await.unwrap();
        let claude = agents.iter().find(|a| a["id"] == "claude").unwrap();
        assert_eq!(claude["status"], "AWAITING_PLAN_APPROVAL", "busy={busy}: {claude}");
        super::super::exit_confirm::clear_for_test(&state);
    }
}
