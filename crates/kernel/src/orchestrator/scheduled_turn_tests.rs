// Tests for the turn a scheduled task begins (rework O4c-R): nobody is sent to work in it before
// the user approved its plan.

use serde_json::{Value, json};

use super::super::dispatch::{DispatchOptions, dispatch};
use super::super::exit_confirm::test_state_in;
use super::super::local_publish_tests::{RUN, contents, worked};
use super::super::local_run_tests::{Fixture, proposal, task};
use super::super::plan_revise::{CardRequest, revise};
use super::super::plans::{UserRequest, propose};
use super::super::stopping::{Asked, NOT_STARTED, on_behalf};
use super::super::{approve, batch_review, chat, direct, recovery, recovery_ops, shown};
use super::*;
use crate::db;
use crate::mcp::tools::dispatch_worker;
use crate::schedule::gate::{Facts, refused_text};
use crate::schedule::model::Reason;

const SCHEDULED: &str = r#"{"kind":"schedule","scheduleId":"sch_gone","name":"早会"}"#;

async fn sql(f: &Fixture, text: String) {
    f.state.db.call(move |conn| Ok(conn.execute_batch(&text)?)).await.unwrap();
}

/// The fixture's session after a scheduled task said `m_user` and plan approval was switched off.
/// There is no such task (any more): what holds is the mark on the message.
async fn scheduled_turn(label: &str) -> Fixture {
    let f = Fixture::new(label).await;
    sql(&f, format!("UPDATE messages SET source_json = '{SCHEDULED}'; UPDATE sessions SET require_plan_approval = 0;")).await;
    f
}

async fn waits(f: &Fixture) -> bool {
    let sid = f.session.clone();
    f.state.db.call(move |conn| waits_for_user(conn, &sid)).await.unwrap()
}

fn work() -> Value {
    json!({"agent_id": "codex", "task_title": "改说明", "execution_spec": "改说明", "target_files": ["说明.txt"]})
}

// B1, path A: planned from a scheduled message, the plan waits although the session no longer asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_plan_waits_with_approval_switched_off() {
    let f = scheduled_turn("turn-plan").await;
    propose(&f.state, proposal(&f)).await.unwrap();
    assert!(f.state.orchestrator.registry().all().is_empty(), "nobody is sent to work");
    let sid = f.session.clone();
    let messages = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let plans: Vec<_> =
        messages.iter().filter(|m| m["planPayload"].is_object()).map(|m| (&m["type"], &m["planPayload"]["status"])).collect();
    assert_eq!(plans, [(&json!("PLAN_APPROVAL_CARD"), &json!("PENDING"))]);
    f.end().await;
}

// B1, path B: over MCP nobody is sent to work before the user approved, and somebody is after it.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_sends_nobody_to_work_before_the_user_approved() {
    let f = scheduled_turn("turn-mcp").await;
    let refused = dispatch_worker(&f.state, &work(), &f.session).await.unwrap_err();
    assert_eq!(refused.code, Some("SCHEDULED_TURN_NEEDS_APPROVAL"));
    assert_eq!(refused.message, "这一轮是定时任务发起的，要等你批准方案后才能派活（SCHEDULED_TURN_NEEDS_APPROVAL）");
    f.card("plan_a", json!({})).await;
    assert!(dispatch_worker(&f.state, &work(), &f.session).await.is_err(), "a waiting plan is no approval");
    assert!(f.state.orchestrator.registry().all().is_empty());
    f.card("plan_a2", json!({"status": "APPROVED"})).await;
    dispatch_worker(&f.state, &work(), &f.session).await.unwrap();
    assert_eq!(f.state.orchestrator.registry().all().len(), 1);
    f.end().await;
}

// B1: another kernel (or MCP process) on the same folder knows it from the file alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_mark_outlives_the_kernel() {
    let f = scheduled_turn("turn-restart").await;
    let next = test_state_in(&f.data, crate::pty::PtyManager::new);
    assert_eq!(next.db.call(settle_cut_off).await.unwrap(), 0);
    let refused = dispatch_worker(&next, &work(), &f.session).await.unwrap_err();
    assert_eq!(refused.code, Some(NEEDS_APPROVAL));
    let sid = f.session.clone();
    assert!(next.db.call(move |conn| waits_for_user(conn, &sid)).await.unwrap());
    tokio::task::spawn_blocking(move || next.db.close()).await.unwrap();
    f.end().await;
}

// B1: where a scheduled turn ends, and which plan of it counts.
#[tokio::test(flavor = "multi_thread")]
async fn the_turn_lasts_until_the_user_speaks_in_person() {
    let f = Fixture::new("turn-ends").await;
    let say = async |id: &str, content: &str, source: &str| {
        let text = format!(
            "INSERT INTO messages (id, session_id, sender_id, type, content, attachments_json, source_json, timestamp)
             VALUES ('{id}', '{}', 'user', 'USER_TEXT', '{content}', '[]', {source}, 1);",
            f.session
        );
        sql(&f, text).await;
    };
    assert!(!waits(&f).await, "the user's own message");
    say("m_task", "汇报一下进度", &format!("'{SCHEDULED}'")).await;
    assert!(waits(&f).await, "no plan yet");
    let origin = |status: &str| json!({"originMessageId": "m_task", "status": status});
    f.card("other", json!({"status": "APPROVED"})).await;
    assert!(waits(&f).await, "the approval of another turn does not count");
    for status in ["PENDING", "REVISION_REQUESTED", "CANCELLED", "APPROVED"] {
        f.card(&format!("p_{status}"), origin(status)).await;
        assert_eq!(waits(&f).await, status != "APPROVED", "{status}");
    }
    say("m_note", "修改意见：再细一点", "NULL").await;
    assert!(!waits(&f).await, "a note ends nothing");
    f.card("p_next", origin("PENDING")).await;
    assert!(waits(&f).await, "the next stage or a revision waits again");
    say("m_note2", "修改意见：再细一点", "NULL").await;
    assert!(waits(&f).await, "a note is no approval");
    f.card("p_auto", origin("APPROVED")).await;
    sql(&f, "UPDATE messages SET type = 'SUPERVISOR_PLAN' WHERE id = 'msg_p_auto';".into()).await;
    assert!(waits(&f).await, "a plan that started by itself is not approved by the user");
    say("m_own", "你好", "NULL").await;
    assert!(!waits(&f).await, "the user speaks: a turn of their own");
    sql(&f, "UPDATE messages SET planning_open = 1 WHERE id = 'm_task';".into()).await;
    assert!(waits(&f).await, "the scheduled turn is still being planned");
    sql(&f, "UPDATE messages SET planning_open = 0;".into()).await;
    say("m_damaged", "汇报", "'not json'").await;
    assert!(waits(&f).await, "a damaged mark is a mark");
    say("m_own2", "你好", "NULL").await;
    say("m_posing", &super::super::intent::revision_note("再细一点"), &format!("'{SCHEDULED}'")).await;
    assert!(waits(&f).await, "what a task says begins a turn, even if it reads like a note");
    f.end().await;
}

// B1: revising a scheduled plan is planning for that turn again, and its new plan waits too.
#[tokio::test(flavor = "multi_thread")]
async fn a_revision_belongs_to_the_scheduled_turn() {
    let f = scheduled_turn("turn-revise").await;
    f.card("plan_a", json!({})).await;
    sql(
        &f,
        "CREATE TEMP TABLE seen (n); CREATE TEMP TRIGGER watch AFTER UPDATE OF planning_open ON messages BEGIN
           INSERT INTO seen VALUES (NEW.planning_open); END;"
            .into(),
    )
    .await;
    let request = CardRequest { plan_id: "plan_a".into(), message_id: None, text: Some("再细一点".into()) };
    revise(&f.state, &f.session, request).await.unwrap();
    let opened: Option<i64> = f.state.db.call(|conn| Ok(conn.query_row("SELECT max(n) FROM seen", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(opened, Some(1), "it counted as planning meanwhile");
    assert!(waits(&f).await);
    assert!(dispatch_worker(&f.state, &work(), &f.session).await.is_err());
    f.end().await;
}

// B1: a scheduled sentence neither approves, nor compacts, nor names a member, whatever got it here.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_message_only_ever_plans() {
    let f = scheduled_turn("turn-words").await;
    f.card("plan_a", json!({})).await;
    for content in ["确认方案", "/compact", "@codex 改说明"] {
        let request = UserRequest { content: content.into(), scheduled: true, ..UserRequest::default() };
        let refused = chat::orchestrate(&f.state, &f.session, request, Vec::new(), "m_user").await.unwrap_err();
        assert_eq!(refused, "定时任务不能替你确认方案，也不能点名成员直接派活", "{content}");
    }
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    assert!(f.state.orchestrator.registry().all().is_empty());
    f.end().await;
}

// AP1: a scheduled task says nothing of what was shown (`shown: None`). That never stands for a yes: its message
// is refused with a digest as well as without one, and an approval without one is refused whoever sends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_turn_without_a_digest_is_no_way_past_the_check() {
    let f = scheduled_turn("turn-shown").await;
    f.card("plan_a", json!({})).await;
    assert!(UserRequest::default().shown.is_none(), "what schedule/tick.rs posts with");
    let card = shown::plan_card(&f.state, &f.session, "plan_a", None, &json!({})).await.unwrap();
    let digest = card["digest"].as_str().unwrap().to_string();
    for shown in [None, Some(digest.clone())] {
        let request = UserRequest { content: "确认方案".into(), scheduled: true, shown: shown.clone(), ..UserRequest::default() };
        let refused = chat::orchestrate(&f.state, &f.session, request, Vec::new(), "m_user").await.unwrap_err();
        assert_eq!(refused, "定时任务不能替你确认方案，也不能点名成员直接派活", "{shown:?}");
    }
    let revision = f.plan("plan_a").await["revisionCount"].clone();
    for none in [Value::Null, json!("")] {
        let request = json!({"planId": "plan_a", "revisionCount": revision, "shown": none});
        let refused = approve::approve(&f.state, &f.session, &request).await.unwrap_err();
        assert_eq!(refused.code, Some(shown::MISSING), "{}", refused.message);
    }
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    assert!(f.run("run_plan_a").await.is_none() && f.state.orchestrator.registry().all().is_empty());
    // The same card with what it showed: the user's click.
    let request = json!({"planId": "plan_a", "revisionCount": revision, "shown": digest});
    approve::approve(&f.state, &f.session, &request).await.unwrap();
    assert_eq!(f.plan("plan_a").await["status"], "APPROVED");
    f.end().await;
}

// A stop that came after somebody was asked for and before the work began: nobody is sent, and the plan
// goes on waiting for the user.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_in_a_scheduled_turn_leaves_the_plan_waiting() {
    let f = scheduled_turn("turn-stopped").await;
    f.card("plan_s", json!({})).await;
    let asked = Asked::now(&f.state, &f.session);
    f.state.orchestrator.registry().stops.stop(&f.session);
    let refused = on_behalf(asked.clone(), f.approve("plan_s")).await.unwrap_err();
    assert_eq!(refused, NOT_STARTED);
    let refused = on_behalf(asked, dispatch_worker(&f.state, &work(), &f.session)).await.unwrap_err();
    assert_eq!(refused.code, Some(NEEDS_APPROVAL), "who may be sent is asked before the stop is");
    assert_eq!(f.plan("plan_s").await["status"], "PENDING");
    assert!(waits(&f).await && f.state.orchestrator.registry().all().is_empty());
    f.end().await;
}

// B1: resuming a run needs the user's approval of its plan; nothing a scheduled turn leaves behind has it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_of_an_unapproved_scheduled_plan_cannot_be_resumed() {
    let f = scheduled_turn("turn-resume").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let run = f.run("run_plan_a").await.unwrap();
    let approved = |run: Value| f.state.db.call(move |conn| Ok(super::super::recovery::assert_approved(conn, &run).map(|_| ())));
    approved(run.clone()).await.unwrap().unwrap();
    for status in ["PENDING", "REVISION_REQUESTED", "CANCELLED"] {
        sql(
            &f,
            format!("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', '{status}') WHERE id = 'msg_plan_a';"),
        )
        .await;
        assert!(approved(run.clone()).await.unwrap().is_err(), "{status}");
    }
    f.end().await;
}

// O4c-R2, write-back: a run of a scheduled turn that carries no approval of the user is not written into
// their folder, whatever let it start; it waits for their click.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_run_the_user_did_not_approve_is_not_written_back() {
    let f = scheduled_turn("turn-folder").await;
    let options = DispatchOptions { run_id: "run_loose".into(), allow_auto_publish: true, ..Default::default() };
    dispatch(&f.state, &f.session, &[task()], "改说明", options).await.unwrap();
    let (live, _) = f.state.orchestrator.registry().all().remove(0);
    let mut run = live.lock().await;
    let (candidate, sha) = worked(&run.integration.clone().unwrap()).await;
    run.candidate_sha = sha.clone();
    let before = contents(&f.user);
    let (phase, told) = batch_review::write_back(&f.state, &mut run, &candidate, &Default::default()).await;
    assert_eq!(contents(&f.user), before, "written without the user");
    assert_eq!(phase, "REVIEWED", "{told}");
    assert!(told.contains("写回要你点头"), "{told}");
    assert_ne!(f.head().await, sha);
    candidate.close(false).await.unwrap();
    drop(run);
    f.state.orchestrator.registry().remove("run_loose");
    f.end().await;
}

// O4c-R2, reassignment: a task of a scheduled turn changes hands by the user's click only, and only under
// a plan the user approved.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_task_is_reassigned_by_the_user_only() {
    let f = scheduled_turn("turn-reassign").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    f.leave("plan_a", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "lockedAgentIds": {"t1": "codex"}})).await;
    let member = |id: &str, installed: bool| json!({"id": id, "name": id, "displayName": id, "installed": installed, "executablePath": format!("/fixture/{id}"), "modelId": "default-model"});
    *f.state.cli_store.write().unwrap() = vec![member("codex", false), member("gemini", true)];
    let holder = async || f.run(RUN).await.unwrap()["lockedAgentIds"]["t1"].clone();

    // The member is gone and another one would do: that is offered, never done.
    let run = f.run(RUN).await.unwrap();
    let roster = recovery::agents(&f.state, "claude").await;
    let shown = recovery::inspect(&f.state, &run, &roster, false).await.map_err(|e| e.message).unwrap().preview;
    assert_eq!(shown["suggestion"]["alternatives"][0]["id"], "gemini", "{shown}");
    assert!(shown["actions"].as_array().unwrap().contains(&json!("reassign")), "{shown}");
    recovery_ops::reconcile(&f.state).await;
    assert_eq!(holder().await, "codex", "reassigned without the user");

    let click = async |key: &str| {
        let request = json!({"action": "reassign", "revision": shown["revision"], "expectedSha": shown["expectedSha"],
            "idempotencyKey": key, "taskId": "t1", "agentId": "gemini", "shown": shown["suggestion"]["alternatives"][0]["shown"]});
        recovery_ops::confirm(&f.state, &f.session, RUN, &request).await
    };
    let status = async |to: &str| {
        sql(
            &f,
            format!("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', '{to}') WHERE id = 'msg_plan_a';"),
        )
        .await;
    };
    status("PENDING").await;
    assert!(click("k1").await.is_err(), "reassigned under a plan nobody approved");
    assert_eq!(holder().await, "codex");
    status("APPROVED").await;
    click("k2").await.map_err(|e| e.message).unwrap();
    assert_eq!(holder().await, "gemini");
    assert!(f.state.orchestrator.registry().all().is_empty(), "work goes on by another click");
    f.finished().await;
}

// What the sessions keep of a revision is exactly what no task may say: the note `revise` stores is the
// one `waits_for_user` passes over and the one the gate refuses.
#[tokio::test(flavor = "multi_thread")]
async fn the_note_of_a_revision_is_what_no_task_may_say() {
    let f = scheduled_turn("turn-note").await;
    f.card("plan_n", json!({})).await;
    let request = CardRequest { plan_id: "plan_n".into(), message_id: None, text: Some("再细一点".into()) };
    revise(&f.state, &f.session, request).await.unwrap();
    let sid = f.session.clone();
    let (session, note) = f
        .state
        .db
        .call(move |conn| {
            let said = "SELECT content FROM messages WHERE session_id = ? AND type = 'USER_TEXT' ORDER BY rowid DESC LIMIT 1";
            Ok((repo::get_session(conn, &sid)?.unwrap(), conn.query_row(said, [&sid], |r| r.get::<_, String>(0))?))
        })
        .await
        .unwrap();
    assert!(note.ends_with("再细一点") && super::super::intent::is_revision_note(&note), "{note}");
    for text in [note.clone(), format!("  {note}"), format!("/plan {note}")] {
        let facts = Facts::read(&f.state, &session, &text).await.unwrap();
        assert_eq!(refused_text(&text, &facts), Some(Reason::RevisionPrefix), "{text}");
    }
    f.end().await;
}

// A process of the MCP server may write for long when the kernel starts: with nothing cut off, the start
// asks for no write lock; with something, it waits for it.
#[test]
fn a_start_with_no_turn_cut_off_needs_no_write_lock() {
    let dir = crate::util::test_dir("turn-idle");
    let mut conn = db::open_database(&dir).unwrap().conn;
    repo::ensure_default_session(&conn, "/w", "claude").unwrap();
    let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
    conn.execute_batch(&format!(
        "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp, source_json) VALUES ('m1', '{session}', 'user', 'USER_TEXT', 'c', 1, '{SCHEDULED}');"
    ))
    .unwrap();
    let writer = db::open_database(&dir).unwrap().conn;
    conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(settle_cut_off(&mut conn).map_err(|e| e.message), Ok(0));
    assert_eq!(crate::schedule::store::mark_stopped_before_start(&conn), Ok(0));
    writer.execute_batch("UPDATE messages SET planning_open = 1; COMMIT; BEGIN IMMEDIATE;").unwrap();
    assert!(settle_cut_off(&mut conn).is_err(), "a turn cut off is written down, so this asks for the lock");
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(settle_cut_off(&mut conn).map_err(|e| e.message), Ok(0), "no run to note it on");
    assert_eq!(conn.query_row("SELECT sum(planning_open) FROM messages", [], |r| r.get::<_, i64>(0)), Ok(0));
}

// M2: a turn the end of the kernel cut off says so on its run; one that has its plan does not.
#[test]
fn turns_cut_off_by_the_end_of_the_kernel_say_so() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    db::run_migrations(&conn, db::MIGRATIONS).unwrap();
    conn.execute_batch(&format!(
        r#"INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s', 't', '', 'claude', 1, 1);
        INSERT INTO schedules (id, session_id, name, content, spec_json, next_run_at, created_at, updated_at) VALUES ('sch', 's', 'n', 'c', '{{}}', 1, 1, 1);
        INSERT INTO messages (id, session_id, sender_id, type, content, timestamp, source_json, planning_open) VALUES
          ('m1', 's', 'user', 'USER_TEXT', 'c', 1, '{SCHEDULED}', 1), ('m2', 's', 'user', 'USER_TEXT', 'c', 1, '{SCHEDULED}', 2), ('m3', 's', 'user', 'USER_TEXT', 'c', 1, '{SCHEDULED}', 0);
        INSERT INTO messages (id, session_id, sender_id, type, content, timestamp, plan_payload_json) VALUES
          ('p2', 's', 'claude', 'PLAN_APPROVAL_CARD', 'c', 1, '{{"originMessageId":"m2","status":"PENDING"}}');
        INSERT INTO schedule_runs (id, schedule_id, run_number, trigger, scheduled_for, status, message_id, started_at, created_at) VALUES
          ('r1', 'sch', 1, 'scheduled', 1, 'posted', 'm1', 1, 1), ('r2', 'sch', 2, 'scheduled', 2, 'posted', 'm2', 1, 1), ('r3', 'sch', 3, 'scheduled', 3, 'posted', 'm3', 1, 1);"#
    ))
    .unwrap();
    assert_eq!(settle_cut_off(&mut conn).unwrap(), 1);
    let run = |id: &str| crate::schedule::store::run(&conn, id).unwrap();
    assert_eq!(run("r1")["reason"], "已经发出，但主控没能完成规划：应用在规划途中退出了。请到会话里重新发送。");
    assert_eq!((&run("r2")["reasonCode"], &run("r3")["reasonCode"]), (&Value::Null, &Value::Null));
    let open: i64 = conn.query_row("SELECT sum(planning_open) FROM messages", [], |r| r.get(0)).unwrap();
    assert_eq!(open, 0);
}

// M1: prompts and memory say that a scheduled task speaks, not the user.
#[test]
fn a_scheduled_message_is_never_the_users_voice() {
    let who = speaker(&json!({ "source": source("sch", "早会") })).unwrap();
    assert_eq!(who, "定时任务「早会」（由用户设定）");
    assert_eq!(speaker(&json!({ "source": read_source("not json") })).as_deref(), Some("定时任务（由用户设定）"));
    assert_eq!(speaker(&json!({ "senderName": "定时任务·早会" })), None, "a name proves nothing");
    assert_eq!(direct::heading(Some(&who), "用户指令"), "[定时任务「早会」（由用户设定）到点发来的话，用户此刻不在说话]");
    assert_eq!(direct::heading(None, "用户指令"), "[用户指令]");
}
