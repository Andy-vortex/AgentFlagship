// Tests for the loop, the checks and the posting of scheduled tasks (block O4d). The instants a
// look works at are literals; no test sleeps or waits for the time of day.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::due::{LATE_TOLERANCE_MS, TICK_MS, WAKE_SETTLE_MS};
use super::super::due_tests::Utc;
use super::super::model::Missed;
use super::super::occurrence::{DAY_MS, MINUTE_MS, id_spread_ms};
use super::super::spec::Spec;
use super::super::store::CostAck;
use super::*;
use crate::util::TestDir;

/// 2026-03-02 (a Monday) 09:00 UTC.
const NINE: i64 = 1_772_442_000_000;
/// A request the supervisor plans; without an installed CLI the plan is a blocked, pending card.
const ASK: &str = "重构 src/a.ts 和 src/b.ts 的登录流程，并补充测试";
const ONE: &str = "sch_0000000000000001";
const TWO: &str = "sch_0000000000000002";

fn task(id: &str, content: &str) -> Schedule {
    Schedule {
        id: id.into(),
        session_id: "s1".into(),
        name: "早会".into(),
        content: content.into(),
        spec: Spec::parse(r#"{"kind":"daily","time":"09:00"}"#).unwrap(),
        enabled: true,
        missed: Missed::Skip,
        grace_minutes: 60,
        next_run_at: NINE,
        last_run_at: None,
        cost_ack: Some(CostAck { at: 5, agent: "claude".into() }),
        created_at: 5,
        updated_at: 6,
        supervisor: "claude".into(),
    }
}

struct Lab {
    state: Shared,
    events: UnboundedReceiver<Value>,
    dir: TestDir,
}

/// A kernel state with session `s1` (plans wait for the user) and these tasks, written straight to
/// the database, past the checks of the routes.
async fn lab(tag: &str, tasks: Vec<Schedule>) -> Lab {
    let (dir, state) = crate::orchestrator::exit_confirm::test_state(tag);
    let events = state.hub.tap_for_test();
    let lab = Lab { state, events, dir };
    lab.sql("INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', 't', '', 'claude', 1, 1), ('s2', 't', '', 'claude', 1, 1);").await;
    lab.db(move |conn| tasks.iter().for_each(|t| store::insert(conn, t).unwrap())).await;
    lab
}

impl Lab {
    async fn db<T: Send + 'static>(&self, job: impl FnOnce(&mut Connection) -> T + Send + 'static) -> T {
        self.state.db.call(move |conn| Ok(job(conn))).await.unwrap()
    }

    async fn sql(&self, text: &'static str) {
        self.db(move |conn| conn.execute_batch(text).unwrap()).await;
    }

    async fn look(&self, now: i64) {
        Runner::default().look(&self.state, moment(now)).await;
    }

    async fn task(&self, id: &'static str) -> Schedule {
        self.db(move |conn| store::get(conn, id).unwrap().unwrap()).await
    }

    /// `(trigger, status, reason code, first slot, occurrences)`, oldest first.
    async fn runs(&self, id: &'static str) -> Vec<(String, String, String, i64, i64)> {
        let rows = self.db(move |conn| store::runs(conn, id, None, 200).unwrap().0).await;
        let text = |v: &Value| v.as_str().unwrap_or("-").to_string();
        rows.iter()
            .rev()
            .map(|r| {
                (
                    text(&r["trigger"]),
                    text(&r["status"]),
                    text(&r["reasonCode"]),
                    r["scheduledFor"].as_i64().unwrap(),
                    r["occurrences"].as_i64().unwrap(),
                )
            })
            .collect()
    }

    /// The sentences posted so far, in every session.
    async fn said(&self) -> Vec<String> {
        self.db(|conn| {
            let mut stmt = conn.prepare("SELECT content FROM messages WHERE type = 'USER_TEXT' ORDER BY rowid").unwrap();
            stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        })
        .await
    }

    async fn plan_status(&self) -> String {
        self.db(|conn| {
            conn.query_row("SELECT json_extract(plan_payload_json, '$.status') FROM messages WHERE type = 'PLAN_APPROVAL_CARD'", [], |r| {
                r.get(0)
            })
            .unwrap()
        })
        .await
    }

    /// Waits until the posted sentence became a plan card.
    async fn planned(&mut self) -> Value {
        loop {
            let event = self.events.recv().await.unwrap();
            if event["message"]["type"] == "PLAN_APPROVAL_CARD" {
                return event["message"].clone();
            }
        }
    }
}

fn moment(now: i64) -> Moment {
    Moment { now, held: 0, wall: util::now_ms(), zone: Arc::new(Utc) }
}

fn start(id: &str) -> i64 {
    NINE + id_spread_ms(id)
}

fn row(status: &str, reason: &str, slot: i64, times: i64) -> (String, String, String, i64, i64) {
    ("scheduled".into(), status.into(), reason.into(), slot, times)
}

/// A plan that waits for the user, as `propose` stores it.
const CARD: &str = r#"INSERT INTO messages (id, session_id, sender_id, type, content, plan_payload_json, timestamp) VALUES ('card', 's1', 'claude', 'PLAN_APPROVAL_CARD', '方案',
  '{"planId":"p1","status":"PENDING","revisionCount":0,"proposedTasks":[{"id":"t","title":"t","assignedTo":"codex"}]}', 1);"#;

// O4d: a due task says its sentence once, as the user, and the plan it leads to waits for the user.
#[tokio::test]
async fn a_due_task_posts_its_sentence_and_the_plan_waits_for_the_user() {
    let mut lab = lab("schedule-post", vec![task(ONE, ASK)]).await;
    lab.look(start(ONE) - 1).await;
    assert_eq!(lab.said().await, Vec::<String>::new());
    lab.look(start(ONE)).await;
    assert_eq!(lab.said().await, [ASK]);
    let sender: (String, String) = lab
        .db(|conn| {
            conn.query_row("SELECT sender_id, sender_name FROM messages WHERE type = 'USER_TEXT'", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
        })
        .await;
    assert_eq!(sender, ("user".into(), "定时任务·早会".into()));
    assert_eq!(lab.runs(ONE).await, [row("posted", "-", NINE, 1)]);
    let after = lab.task(ONE).await;
    assert_eq!((after.next_run_at, after.last_run_at), (NINE + DAY_MS, Some(NINE)));

    let mut kinds = Vec::new();
    let card = loop {
        let event = lab.events.recv().await.unwrap();
        kinds.push(event["type"].as_str().unwrap().to_string());
        if event["type"] == "SCHEDULE_RUN_ADDED" {
            assert_eq!((event["sessionId"].as_str(), event["run"]["status"].as_str()), (Some("s1"), Some("posted")));
            assert!(event["run"]["startedAt"].is_i64() && event["run"]["messageId"].is_string(), "{event}");
        }
        if event["type"] == "SCHEDULE_UPDATED" {
            assert_eq!(event["schedule"]["nextRunAt"], NINE + DAY_MS);
        }
        if event["message"]["type"] == "PLAN_APPROVAL_CARD" {
            break event["message"].clone();
        }
    };
    assert_eq!(kinds[0], "MESSAGE_ADDED");
    assert_eq!(card["planPayload"]["status"], "PENDING");
    assert_eq!(kinds.iter().filter(|k| *k == "SCHEDULE_RUN_ADDED").count(), 1);
    let threads: i64 = lab.db(|conn| conn.query_row("SELECT count(*) FROM thread_nodes", [], |r| r.get(0)).unwrap()).await;
    assert_eq!(threads, 0, "nobody was sent to work");

    // The same slot again, also from a kernel that forgot it had moved on: nothing is said twice.
    lab.look(start(ONE) + TICK_MS).await;
    lab.db(|conn| store::set_next(conn, ONE, NINE).unwrap()).await;
    lab.look(start(ONE) + TICK_MS).await;
    assert_eq!(lab.said().await, [ASK]);
    assert_eq!(lab.task(ONE).await.next_run_at, NINE + DAY_MS);
}

// O4d, G2: a sentence that approves plans never reaches the session, even when it got into the
// table past the routes; the waiting plan stays waiting.
#[tokio::test]
async fn an_approval_phrase_never_approves_a_waiting_plan() {
    let phrases = ["确认方案", " 确认执行。", "开始执行方案", "Approve Plan!", "/skill:x 确认方案", "/plan 确认方案"];
    for phrase in phrases {
        let lab = lab("schedule-g2", vec![task(ONE, phrase)]).await;
        lab.sql(CARD).await;
        lab.look(start(ONE)).await;
        assert_eq!(lab.runs(ONE).await, [row("skipped_gate", "approval_phrase", NINE, 1)], "{phrase}");
        let clicked = run_now(&lab.state, ONE, &moment(NINE)).await.unwrap().unwrap();
        assert_eq!(
            (clicked["status"].as_str(), clicked["reasonCode"].as_str()),
            (Some("skipped_gate"), Some("approval_phrase")),
            "{phrase}"
        );
        assert_eq!(lab.said().await, Vec::<String>::new(), "{phrase}");
        assert_eq!(lab.plan_status().await, "PENDING", "{phrase}");
    }
}

// O4d, G1: a session whose plans go ahead without the user is never spoken in; switched off
// between two slots, the next one is skipped.
#[tokio::test]
async fn a_session_without_plan_approval_is_never_spoken_in() {
    let mut lab = lab("schedule-g1", vec![task(ONE, ASK)]).await;
    lab.look(start(ONE)).await;
    lab.planned().await;
    lab.sql("DELETE FROM messages; UPDATE sessions SET require_plan_approval = 0, plan_status = 'IDLE';").await;
    lab.look(start(ONE) + DAY_MS).await;
    assert_eq!(lab.said().await, Vec::<String>::new());
    assert_eq!(lab.runs(ONE).await[1..], [row("skipped_gate", "approval_off", NINE + DAY_MS, 1)]);
    let clicked = run_now(&lab.state, ONE, &moment(NINE + DAY_MS)).await.unwrap().unwrap();
    assert_eq!(clicked["reasonCode"], "approval_off");
    assert_eq!(lab.said().await, Vec::<String>::new());
}

// O4d, G3: a sentence that names a member goes past planning; it is refused, also when a rename
// made it name one.
#[tokio::test]
async fn a_sentence_that_names_a_member_is_refused() {
    let lab = lab("schedule-g3", vec![task(ONE, "@codex 修一下 src/a.ts"), task(TWO, "@小明 修一下 src/a.ts")]).await;
    lab.sql(
        "INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai', 'http://127.0.0.1:9', '', 1);
         INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('api-1', 'api-1', '小红', 'p', 'm', 1), ('api-2', 'codex', '小蓝', 'p', 'm', 1);",
    )
    .await;
    let session = json!({ "id": "s1", "supervisorAgentId": "claude", "workspacePath": "" });
    let facts = Facts::read(&lab.state, &session, "@小明 x").await.unwrap();
    assert_eq!(gate::refused_text("@小明 x", &facts), None, "nobody is called that yet");
    lab.sql("UPDATE custom_agents SET display_name = '小明';").await;
    let last = start(ONE).max(start(TWO));
    lab.look(last).await;
    assert_eq!(lab.runs(ONE).await, [row("skipped_gate", "direct_mention", NINE, 1)]);
    assert_eq!(lab.runs(TWO).await, [row("skipped_gate", "direct_mention", NINE, 1)]);
    assert_eq!(lab.said().await, Vec::<String>::new());
}

// O4d, G4 and G5: a plan revision and a skill the project did not grant are refused.
#[tokio::test]
async fn revisions_and_skills_that_are_not_granted_are_refused() {
    for (content, reason) in [
        ("修改意见：换个做法", "revision_prefix"),
        ("  修改意见: 换个做法", "revision_prefix"),
        ("/skill:deploy 发布一下", "skill_not_granted"),
    ] {
        let lab = lab("schedule-g45", vec![task(ONE, content)]).await;
        lab.look(start(ONE)).await;
        assert_eq!(lab.runs(ONE).await, [row("skipped_gate", reason, NINE, 1)], "{content}");
        assert_eq!(lab.said().await, Vec::<String>::new(), "{content}");
    }
}

// O4d, ruling 2: no agreement, or one given for another supervisor, and nothing is said; the
// latter is taken back until the user agrees again.
#[tokio::test]
async fn a_changed_supervisor_needs_a_new_agreement() {
    let lab = lab("schedule-cost", vec![task(ONE, ASK)]).await;
    lab.sql("UPDATE sessions SET supervisor_agent_id = 'codex';").await;
    lab.look(start(ONE)).await;
    let after = lab.task(ONE).await;
    assert_eq!((after.cost_ack.clone(), after.enabled), (None, true));
    lab.sql("UPDATE sessions SET supervisor_agent_id = 'claude';").await;
    lab.look(start(ONE) + DAY_MS).await;
    assert_eq!(lab.runs(ONE).await, [row("skipped_gate", "cost_unconfirmed", NINE, 2)]);
    assert_eq!(lab.said().await, Vec::<String>::new());
}

// O4d, G6: whatever is under way in the session, the run is skipped and says why; repeats fold.
#[tokio::test]
async fn a_busy_session_is_left_alone() {
    let thread = "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at) VALUES ('t', 's1', 'codex', 'Codex', 't', 'RUNNING', 1, 1);";
    for (setup, reason) in [
        (CARD, "busy_pending_plan"),
        (thread, "busy_active_thread"),
        ("UPDATE sessions SET plan_status = 'EXECUTING';", "busy_executing"),
        ("UPDATE sessions SET plan_status = 'PLANNING', updated_at = 1000000;", "busy_planning"),
        (
            "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('m', 's1', 'user', 'USER_TEXT', 'x', 1000000);",
            "busy_planning",
        ),
    ] {
        let lab = lab("schedule-busy", vec![task(ONE, ASK)]).await;
        lab.sql(setup).await;
        let before = lab.said().await;
        for day in 0..3 {
            let moment = Moment { wall: 1_000_000 + 4 * MINUTE_MS, ..moment(start(ONE) + day * DAY_MS) };
            Runner::default().look(&lab.state, moment).await;
        }
        assert_eq!(lab.runs(ONE).await, [row("skipped_busy", reason, NINE, 3)], "{setup}");
        assert_eq!(lab.said().await, before, "{setup}");
    }
}

// O4d: a planning status left behind by a planner that failed does not silence the task for good.
#[tokio::test]
async fn a_stale_planning_status_does_not_block_for_ever() {
    let lab = lab("schedule-stale", vec![task(ONE, ASK)]).await;
    lab.sql("UPDATE sessions SET plan_status = 'PLANNING', updated_at = 1000000;").await;
    let session = lab.db(|conn| repo::get_session(conn, "s1").unwrap().unwrap()).await;
    let total =
        lab.db(|conn| crate::orchestrator::store::read_policy(conn).unwrap()["planningTimeoutSeconds"]["total"].as_i64().unwrap()).await;
    let edge = 1_000_000 + total * 1000 + 5 * MINUTE_MS;
    let at = |wall: i64| {
        let session = session.clone();
        lab.db(move |conn| gate::busy(conn, &session, wall).unwrap())
    };
    assert_eq!(at(edge).await, Some(Reason::BusyPlanning));
    assert_eq!(at(edge + 1).await, None);
}

// O4d: two tasks for one session in one look: the second finds it busy.
#[tokio::test]
async fn two_tasks_do_not_talk_over_each_other() {
    let lab = lab("schedule-two", vec![task(ONE, ASK), task(TWO, ASK)]).await;
    lab.look(start(ONE).max(start(TWO))).await;
    assert_eq!(lab.runs(ONE).await, [row("posted", "-", NINE, 1)]);
    let second = lab.runs(TWO).await;
    assert_eq!((second.len(), second[0].1.as_str()), (1, "skipped_busy"), "{second:?}");
    assert_eq!(lab.said().await, [ASK]);
}

// O4d: three slots passed while the kernel was off: one row, nothing said, the next slot is tomorrow's.
#[tokio::test]
async fn missed_slots_are_noted_once_and_not_made_up_for() {
    let lab = lab("schedule-missed", vec![task(ONE, ASK)]).await;
    lab.look(NINE + 2 * DAY_MS + DAY_MS / 2).await;
    assert_eq!(lab.runs(ONE).await, [row("skipped_missed", "missed", NINE, 3)]);
    assert_eq!(lab.said().await, Vec::<String>::new());
    let after = lab.task(ONE).await;
    assert_eq!((after.next_run_at, after.last_run_at), (NINE + 3 * DAY_MS, Some(NINE + 2 * DAY_MS)));
}

// O4d: with make-up on, the latest slot is said and the older ones are noted; past the grace all are noted.
#[tokio::test]
async fn only_the_latest_missed_slot_is_made_up_for() {
    let make_up = || Schedule { missed: Missed::LatestWithinGrace, ..task(ONE, ASK) };
    let within = lab("schedule-makeup", vec![make_up()]).await;
    within.look(start(ONE) + 2 * DAY_MS + 60 * MINUTE_MS).await;
    assert_eq!(within.runs(ONE).await, [row("skipped_missed", "missed", NINE, 2), row("posted", "-", NINE + 2 * DAY_MS, 1)]);
    assert_eq!(within.said().await, [ASK]);
    let past = lab("schedule-toolate", vec![make_up()]).await;
    past.look(start(ONE) + 2 * DAY_MS + 60 * MINUTE_MS + LATE_TOLERANCE_MS + 1).await;
    assert_eq!(past.runs(ONE).await, [row("skipped_missed", "missed", NINE, 3)]);
    assert_eq!(past.said().await, Vec::<String>::new());
}

// O4d: after a long absence the tasks are made up for one look at a time, not all at once.
#[tokio::test]
async fn one_task_is_made_up_for_per_look() {
    let second = Schedule { session_id: "s2".into(), ..task(TWO, ASK) };
    let tasks = [task(ONE, ASK), second].map(|t| Schedule { missed: Missed::LatestWithinGrace, ..t }).to_vec();
    let lab = lab("schedule-burst", tasks).await;
    let mut runner = Runner::default();
    let now = NINE + 30 * MINUTE_MS;
    runner.look(&lab.state, moment(now)).await;
    assert_eq!((lab.said().await.len(), lab.runs(TWO).await.len()), (1, 0), "the second waits untouched");
    assert_eq!(lab.task(TWO).await.next_run_at, NINE);
    runner.look(&lab.state, moment(now + TICK_MS)).await;
    assert_eq!(lab.runs(TWO).await, [row("posted", "-", NINE, 1)]);
    assert_eq!(lab.said().await.len(), 2);
}

// O4d: after an hour of sleep nothing is said for two minutes; that wait does not make a run late.
#[tokio::test]
async fn a_wake_is_waited_out() {
    let lab = lab("schedule-wake", vec![task(ONE, ASK)]).await;
    let mut runner = Runner::default();
    let woke = start(ONE) + LATE_TOLERANCE_MS;
    runner.look(&lab.state, moment(woke - 60 * MINUTE_MS)).await;
    for wait in [0, TICK_MS, 2 * TICK_MS, 3 * TICK_MS] {
        runner.look(&lab.state, moment(woke + wait)).await;
        assert_eq!(lab.runs(ONE).await, [], "{wait} ms after the wake");
    }
    runner.look(&lab.state, moment(woke + WAKE_SETTLE_MS)).await;
    assert_eq!(lab.runs(ONE).await, [row("posted", "-", NINE, 1)]);
}

// O4d, at most once: cut off before the commit nothing is there and the slot is still due; cut off
// after it the message is there, once, and the row says it was never planned.
#[tokio::test]
async fn a_slot_is_said_at_most_once_across_a_crash() {
    let lab = lab("schedule-crash", vec![task(ONE, ASK)]).await;
    let cut = |commit: bool| {
        let state = lab.state.clone();
        async move {
            let (seen, session) =
                state.db.call(|conn| Ok((store::get(conn, ONE)?.unwrap(), repo::get_session(conn, "s1")?.unwrap()))).await.unwrap();
            let facts = Facts::read(&state, &session, ASK).await.unwrap();
            let done = state
                .db
                .call(move |conn| {
                    if !commit {
                        conn.execute_batch(
                            "CREATE TEMP TRIGGER cut BEFORE UPDATE OF next_run_at ON schedules BEGIN SELECT RAISE(ABORT, 'cut'); END;",
                        )?;
                    }
                    let step = settle(conn, &seen, &facts, &moment(start(ONE)), Mode::Slot { may_make_up: true });
                    conn.execute_batch("DROP TRIGGER IF EXISTS cut;")?;
                    Ok(step.is_ok())
                })
                .await
                .unwrap();
            assert_eq!(done, commit);
        }
    };
    cut(false).await;
    assert_eq!((lab.said().await.len(), lab.runs(ONE).await.len()), (0, 0));
    assert_eq!(lab.task(ONE).await.next_run_at, NINE);
    cut(true).await;

    // The next kernel on the same folder.
    let state = crate::orchestrator::exit_confirm::test_state_in(&lab.dir, crate::pty::PtyManager::new);
    let next = Lab { events: state.hub.tap_for_test(), state, dir: crate::util::test_dir("schedule-crash-2") };
    next.db(|conn| store::mark_stopped_before_start(conn).unwrap()).await;
    next.look(start(ONE) + TICK_MS).await;
    assert_eq!(next.said().await, [ASK]);
    assert_eq!(next.runs(ONE).await, [row("posted", "stopped_before_start", NINE, 1)]);
}

// O4d: a message that cannot be written is one failed row; the other tasks go on.
#[tokio::test]
async fn a_failed_post_is_noted_and_does_not_stop_the_others() {
    let second = Schedule { session_id: "s2".into(), ..task(TWO, ASK) };
    let lab = lab("schedule-failed", vec![task(ONE, ASK), second]).await;
    lab.sql("CREATE TEMP TRIGGER full BEFORE INSERT ON messages WHEN NEW.session_id = 's1' BEGIN SELECT RAISE(ABORT, 'full'); END;").await;
    let mut runner = Runner::default();
    let now = start(ONE).max(start(TWO));
    runner.look(&lab.state, moment(now)).await;
    runner.look(&lab.state, moment(now + TICK_MS)).await;
    assert_eq!(lab.runs(ONE).await, [row("failed", "post_failed", NINE, 1)]);
    assert_eq!(lab.runs(TWO).await, [row("posted", "-", NINE, 1)]);
    assert_eq!(lab.said().await, [ASK]);
}

// O4d: shutdown waits for a run that is being handed over; one that has not begun is not posted.
#[tokio::test]
async fn shutdown_lets_a_run_finish_and_starts_no_new_one() {
    let lab = lab("schedule-stop", vec![task(ONE, ASK)]).await;
    let posting = lab.state.hub.posting.lock().await;
    let looking = tokio::spawn({
        let state = lab.state.clone();
        async move { Runner::default().look(&state, moment(start(ONE))).await }
    });
    let stopping = tokio::spawn({
        let state = lab.state.clone();
        async move {
            state.orchestrator.shut_down();
            finish(&state, std::time::Duration::from_secs(600)).await;
        }
    });
    while !lab.state.orchestrator.shutting_down() {
        tokio::task::yield_now().await;
    }
    lab.db(|_| ()).await;
    assert!(!stopping.is_finished(), "a run is being handed over");
    drop(posting);
    stopping.await.unwrap();
    looking.await.unwrap();
    assert_eq!((lab.said().await.len(), lab.runs(ONE).await.len()), (0, 0), "nothing begins after the stop");
    assert_eq!(lab.task(ONE).await.next_run_at, NINE, "the slot is still there for the next start");
    assert!(run_now(&lab.state, ONE, &moment(NINE)).await.is_err());
}

// O4d: "run now" goes through the same checks, works on a switched-off task and moves no slot.
#[tokio::test]
async fn run_now_posts_once_and_moves_no_slot() {
    let mut lab = lab("schedule-now", vec![Schedule { enabled: false, ..task(ONE, ASK) }]).await;
    let run = run_now(&lab.state, ONE, &moment(NINE - DAY_MS)).await.unwrap().unwrap();
    assert_eq!(
        (run["trigger"].as_str(), run["status"].as_str(), run["scheduledFor"].as_i64()),
        (Some("manual"), Some("posted"), Some(NINE - DAY_MS))
    );
    assert!(run["startedAt"].is_i64());
    assert_eq!(lab.task(ONE).await.next_run_at, NINE);
    assert_eq!(lab.planned().await["planPayload"]["status"], "PENDING");
    let again = run_now(&lab.state, ONE, &moment(NINE - DAY_MS + 1)).await.unwrap().unwrap();
    assert_eq!(again["reasonCode"], "busy_pending_plan");
    assert_eq!(lab.said().await, [ASK]);
    assert_eq!(run_now(&lab.state, TWO, &moment(NINE)).await.unwrap(), None);
    lab.look(start(ONE)).await;
    assert_eq!(lab.said().await, [ASK], "a switched-off task has no slots");
}

// O4d: a stored slot the schedule does not have (the zone or the clock changed) is moved, silently.
#[tokio::test]
async fn a_slot_the_schedule_does_not_have_is_moved() {
    let lab = lab("schedule-moved", vec![Schedule { next_run_at: NINE + 5 * DAY_MS, ..task(ONE, ASK) }]).await;
    lab.look(NINE - 60 * MINUTE_MS).await;
    assert_eq!(lab.task(ONE).await.next_run_at, NINE);
    lab.db(|conn| store::set_next(conn, ONE, NINE - 30 * MINUTE_MS).unwrap()).await;
    lab.look(NINE - 20 * MINUTE_MS).await;
    assert_eq!(lab.task(ONE).await.next_run_at, NINE);
    assert_eq!(lab.runs(ONE).await, []);
}

// O4d: a task changed after its facts were read is settled anew, never with the old facts.
#[tokio::test]
async fn a_task_changed_on_the_way_is_not_posted_with_old_facts() {
    let lab = lab("schedule-changed", vec![task(ONE, ASK)]).await;
    let (seen, session) = lab.db(|conn| (store::get(conn, ONE).unwrap().unwrap(), repo::get_session(conn, "s1").unwrap().unwrap())).await;
    for change in [
        "UPDATE schedules SET content = '确认方案';",
        "UPDATE sessions SET workspace_path = '/other';",
        "UPDATE schedules SET enabled = 0;",
        "DELETE FROM schedules;",
    ] {
        let facts = Facts::read(&lab.state, &session, ASK).await.unwrap();
        let seen = seen.clone();
        let stale = lab
            .db(move |conn| {
                conn.execute_batch(&format!("SAVEPOINT s; {change}")).unwrap();
                conn.execute_batch("RELEASE s;").unwrap();
                let step = settle(conn, &seen, &facts, &moment(start(ONE)), Mode::Slot { may_make_up: true }).unwrap();
                conn.execute_batch(&format!(
                    "UPDATE schedules SET content = '{ASK}', enabled = 1; UPDATE sessions SET workspace_path = '';"
                ))
                .unwrap();
                step.is_none()
            })
            .await;
        assert!(stale, "{change}");
        assert_eq!(lab.said().await, Vec::<String>::new(), "{change}");
    }
}

// O4c-R M4: a slot that is already posted is passed over without a word, also when the task's own
// memory of its next slot was set back: no second message and no row that claims a failure.
#[tokio::test]
async fn a_posted_slot_that_comes_again_is_passed_over_silently() {
    let mut lab = lab("schedule-again", vec![task(ONE, ASK)]).await;
    lab.look(start(ONE)).await;
    lab.planned().await;
    lab.sql("DELETE FROM messages; UPDATE sessions SET plan_status = 'IDLE';").await;
    lab.db(|conn| store::set_next(conn, ONE, NINE).unwrap()).await;
    lab.look(start(ONE) + TICK_MS).await;
    assert_eq!(lab.said().await, Vec::<String>::new());
    assert_eq!(lab.runs(ONE).await, [row("posted", "-", NINE, 1)]);
    assert_eq!(lab.task(ONE).await.next_run_at, NINE + DAY_MS);
}

// O4c-R M4: after the clock was set back, the next slot is the first one that was not posted yet.
#[tokio::test]
async fn a_clock_set_back_does_not_announce_a_posted_slot() {
    let lab = lab("schedule-back", vec![task(ONE, ASK)]).await;
    lab.look(start(ONE)).await;
    lab.look(NINE - 60 * MINUTE_MS).await;
    assert_eq!(lab.task(ONE).await.next_run_at, NINE + DAY_MS);
    lab.look(start(ONE)).await;
    assert_eq!(lab.runs(ONE).await, [row("posted", "-", NINE, 1)]);
}

// O4c-R M4 and compacting: what a `/plan` prefix hides is looked at too, and the command that
// compacts the memory is no sentence for the supervisor.
#[tokio::test]
async fn hidden_revisions_and_the_compact_command_are_refused() {
    for (content, reason) in [
        ("/plan 修改意见：换个做法", "revision_prefix"),
        ("/skill:x 修改意见: 换个做法", "revision_prefix"),
        ("/compact", "compact_command"),
        ("/COMPACT 只留重点", "compact_command"),
        (" /压缩记忆", "compact_command"),
    ] {
        let lab = lab("schedule-hidden", vec![task(ONE, content)]).await;
        lab.look(start(ONE)).await;
        assert_eq!(lab.runs(ONE).await, [row("skipped_gate", reason, NINE, 1)], "{content}");
        assert_eq!(lab.said().await, Vec::<String>::new(), "{content}");
    }
}

impl Lab {
    /// Waits until nothing plans for a scheduled message any more, or somebody was sent to work, then
    /// answers its run row.
    async fn over(&self) -> Value {
        loop {
            const OVER: &str = "SELECT (SELECT sum(planning_open) FROM messages) = 0 OR EXISTS (SELECT 1 FROM thread_nodes)";
            if self.db(|conn| conn.query_row(OVER, [], |r| r.get(0)).unwrap()).await {
                return self.db(|conn| store::runs(conn, ONE, None, 1).unwrap().0.remove(0)).await;
            }
            tokio::task::yield_now().await;
        }
    }
}

// O4c-R B1: a member renamed right after the message was posted makes the sentence name one, with
// plan approval switched off at the same moment. Nobody is sent to work, and (M2) the run says why
// nothing came of it.
#[tokio::test]
async fn a_name_that_appears_after_posting_sends_nobody_to_work() {
    let mut lab = lab("schedule-race", vec![task(ONE, "@小明 修一下 src/a.ts")]).await;
    lab.sql(
        "INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai', 'http://127.0.0.1:9', '', 1);
         INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('api-1', 'api-1', '小红', 'p', 'm', 1);
         CREATE TEMP TRIGGER rename AFTER INSERT ON messages BEGIN
           UPDATE custom_agents SET display_name = '小明'; UPDATE sessions SET require_plan_approval = 0;
         END;",
    )
    .await;
    lab.look(start(ONE)).await;
    let run = lab.over().await;
    let threads: i64 = lab.db(|conn| conn.query_row("SELECT count(*) FROM thread_nodes", [], |r| r.get(0)).unwrap()).await;
    assert_eq!(threads, 0);
    assert_eq!((run["status"].as_str(), run["reasonCode"].as_str()), (Some("posted"), Some("turn_failed")), "{run}");
    assert_eq!(run["reason"], "已经发出，但主控没能完成规划：定时任务不能替你确认方案，也不能点名成员直接派活。请到会话里重新发送。");
    assert!(run["startedAt"].is_i64());
    let mut told = Vec::new();
    while let Ok(event) = lab.events.try_recv() {
        if event["type"] == "SCHEDULE_RUN_ADDED" {
            told.push(event["run"].clone());
        }
    }
    assert_eq!(told.iter().map(|r| r["reasonCode"].as_str()).collect::<Vec<_>>(), [None, Some("turn_failed")]);
    assert_eq!(told[1], run, "the sockets get the row as it is stored");
}

// O4c-R B1: the message says itself that a task posted it, also after the task is gone.
#[tokio::test]
async fn the_message_keeps_who_said_it() {
    let mut lab = lab("schedule-source", vec![task(ONE, ASK)]).await;
    lab.look(start(ONE)).await;
    let announced = loop {
        let event = lab.events.recv().await.unwrap();
        if event["type"] == "MESSAGE_ADDED" {
            break event["message"].clone();
        }
    };
    assert_eq!(announced["source"], json!({ "kind": "schedule", "scheduleId": ONE, "name": "早会" }));
    lab.sql("DELETE FROM schedules;").await;
    let kept = lab.db(|conn| repo::list_messages(conn, "s1").unwrap().remove(0)).await;
    assert_eq!(kept, announced);
}

// O4d: this path starts no program, approves nothing and writes nothing back. The only way out of
// it is the entry a typed message takes.
#[test]
fn the_loop_has_no_other_way_out() {
    for source in [include_str!("tick.rs"), include_str!("gate.rs"), include_str!("store.rs"), include_str!("due.rs")] {
        let code: String = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        for word in [
            "Command",
            "process::",
            "pty.",
            "approve::",
            "approve(",
            "consent",
            "writeback",
            "dispatch",
            "spawn_directive",
            "local::",
            "quotas",
        ] {
            assert!(!code.contains(word), "{word}");
        }
    }
    assert_eq!(include_str!("tick.rs").matches("begin_turn(").count(), 1);
}
