//! P1 at every entrance that lets somebody lead or plan, and the list a plan is made for (P4, P5, G1):
//! refused where the user sees why, as always where it is allowed, and byte for byte what it was while
//! nothing is enforced.

use std::path::Path;

use serde_json::{Value, json};

use super::budget::{Budget, Limits};
use super::complexity::{self, Level};
use super::plan_gate_fixture_tests::{GOAL, IDLE, LEAD, NAMED, NOBODY, Office, STAFF, answer, every_entrance, plan};
use super::planner::{DraftError, PlanInput, build_draft};
use super::{plan_gate, plans, routing, runs, store};
use crate::org::effective::Applied;
use crate::org::supervise::{NO_WORKERS, planners};

const CLAUDE: &str = "“克劳德”的职位“员工”不允许当主控。可以在“设置 → 团队 → 组织架构”里改。";
const CODEX: &str = "“小码”的职位“员工”不允许当主控。可以在“设置 → 团队 → 组织架构”里改。";
const BOSS: &str = "“接口主控”的职位“员工”不允许当主控。可以在“设置 → 团队 → 组织架构”里改。";
/// Everybody holds the position that allows everything.
const EVERYBODY: [(&str, u64, Option<&str>); 4] =
    [("claude", LEAD, None), ("codex", LEAD, None), ("gemini", LEAD, None), ("api_boss", LEAD, None)];

fn refused(message: &str) -> Value {
    json!({"error": message, "code": "SUPERVISOR_NOT_PERMITTED"})
}

use crate::org::unreadable::REFUSED as UNREADABLE;

/// Damages every stored position as an edit by hand can; `mend` puts them back.
async fn spoil(o: &Office) {
    let sql = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json))";
    o.state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap();
}

async fn mend(o: &Office) {
    let sql = "UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was')";
    o.state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap();
}

async fn org_now(o: &Office) -> Applied {
    o.state.db.call(|conn| Applied::now(conn)).await.unwrap()
}

pub(super) fn drafting(agents: &[Value], supervisor: &str, goal: &str) -> PlanInput {
    PlanInput {
        workspace: "/w".into(),
        supervisor_id: supervisor.into(),
        goal: goal.into(),
        said_by: None,
        attachments: vec![],
        memories: vec![],
        agents: agents.to_vec(),
        feedback: vec![],
        assessment: complexity::assess(&complexity::Input { text: goal, ..Default::default() }),
        supervisor_route: None,
        worker_preview: None,
        policy: json!({}),
        api: None,
        project_blueprint: String::new(),
        repo_map: String::new(),
        skill: None,
        prerequisites: vec![],
        session_memory: String::new(),
    }
}

pub(super) async fn draft(input: &PlanInput, org: &Applied) -> Result<super::budget::Planned, DraftError> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut budget = Budget::new(Limits::from_json(&json!({})), input.assessment.level);
    let drafted = build_draft(input, org, &Default::default(), &mut budget, &tx).await;
    drop(tx);
    drain.await.unwrap();
    drafted
}

// ---- nothing enforced ----

/// `now` is what the kernel made of the same before positions were asked, byte for byte.
fn as_before(now: &[Value]) {
    let before: Vec<Value> = serde_json::from_str(include_str!("plan_gate_off.json")).unwrap();
    assert_eq!((now.len(), before.len()), (15, 15));
    for (now, before) in now.iter().zip(&before) {
        assert_eq!(now[0], before[0]);
        let (a, b) = (now[1].as_str().unwrap(), before[1].as_str().unwrap());
        if a != b {
            let same = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count().saturating_sub(100);
            let part = |s: &str| s.chars().skip(same).take(400).collect::<String>();
            panic!("{}\n   now: {}\nbefore: {}", now[0], part(a), part(b));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn with_nothing_enforced_every_entrance_does_what_it_did() {
    as_before(&every_entrance(false, true, &NOBODY).await);
}

/// `line` with the member lists of its planning requests as they are without positions: exactly the three
/// notes, the rule after them and the bytes they add to the length of the request are taken back.
fn without_notes(line: &mut Value) -> usize {
    const NOTE: &str = "经理，职责：职责";
    let rule = format!("\\\\n{}", crate::org::duty_block::PLAN_RULE);
    let text = line[1].as_str().unwrap().to_string();
    let mut parts = text.split("content-length: ");
    let (mut out, mut lists) = (parts.next().unwrap().to_string(), 0);
    for part in parts {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap();
        let (mut length, mut rest) = (part[..digits].parse::<usize>().unwrap(), part[digits..].to_string());
        if rest.contains(&rule) {
            lists += 1;
            for (name, role) in [("克劳德", "全栈架构师"), ("小码", "核心编码工程师"), ("小双", "长上下文分析专家")]
            {
                let noted = format!("({name}, {NOTE})");
                assert_eq!(rest.matches(&noted).count(), 1, "{rest}");
                rest = rest.replace(&noted, &format!("({name}, {role})"));
                length = length + role.len() - NOTE.len();
            }
            assert_eq!(rest.matches(&rule).count(), 1);
            rest = rest.replace(&rule, "");
            // A line break is two bytes in the request.
            length -= 2 + crate::org::duty_block::PLAN_RULE.len();
        }
        out.push_str(&format!("content-length: {length}{rest}"));
    }
    // What the prompts are estimated at grew by the same: 80 tokens for a list without `claude`,
    // who leads there, and 77.5 for the lists without `api_boss`.
    for (noted, before) in [(1458, 1378), (1823, 1745), (1945, 1868)] {
        assert!(!out.contains(&format!("\"input\":{before},")), "token count without notes ({before}) must not appear before replacement");
        out = out.replace(&format!("\"input\":{noted},"), &format!("\"input\":{before},"));
    }
    line[1] = json!(out);
    lists
}

// Enforced, but with a position for everybody that allows everything: the same again, but that a planner is
// told of the positions.
#[tokio::test(flavor = "multi_thread")]
async fn who_may_everything_goes_on_as_before() {
    let mut now = every_entrance(true, false, &EVERYBODY).await;
    // The plan, and with its revision the plan's request again.
    let lists: Vec<usize> = now.iter_mut().map(without_notes).collect();
    assert_eq!(lists, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0]);
    as_before(&now);
}

// What the members did for a plan is told before the plan is: told later it would be missed, or show them
// still at work.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_waits_until_its_members_were_told() {
    let mut o = Office::new("api_boss", vec![plan("codex")]).await;
    let (state, mut told) = (o.state.clone(), o.state.hub.tap_for_test());
    let watch = async {
        while told.recv().await.unwrap()["type"] != "AGENTS_UPDATED" {}
        // The model is asked only after this; what is told of it has to wait.
        let turn = state.hub.announcing.lock().await;
        while told.recv().await.unwrap()["type"] != "MESSAGE_STREAM_DELTA" {}
        for _ in 0..200 {
            state.db.call(|_| Ok(())).await.unwrap();
        }
        while let Ok(event) = told.try_recv() {
            assert_ne!(event["message"]["type"], "PLAN_APPROVAL_CARD", "the plan did not wait");
        }
        drop(turn);
    };
    // Only against a test that hangs: an event that does not come, or a plan that waits for itself.
    let both = async { tokio::join!(o.say(GOAL), watch) };
    let (ended, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), both).await.expect("the plan or its events do not come");
    ended.unwrap();
    let events = o.events();
    let card = events.iter().position(|e| e["message"]["type"] == "PLAN_APPROVAL_CARD").unwrap();
    let status = |e: &Value| e["agents"].as_array().and_then(|a| a.iter().find(|a| a["id"] == "api_boss")).map(|a| a["status"].clone());
    let (before, after) = events.split_at(card);
    let status_of = |events: &[Value]| events.iter().filter_map(status).collect::<Vec<_>>();
    assert!(status_of(before).len() > 2 && status_of(before).iter().all(|s| s == "PLANNING"), "{:?}", status_of(before));
    assert_eq!(status_of(after), ["AWAITING_PLAN_APPROVAL"]);
    o.end().await;
}

/// The planner has answered, and is paid, while another process holds the database's write lock; then the
/// user stops everything, or the kernel ends. Its usage is there in the end, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_planner_that_is_stopped_while_its_usage_waits_is_still_paid() {
    let soon = std::time::Duration::from_secs(60);
    for ends in [false, true] {
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let mut reply = plan("codex");
        reply.gate = Some(gate.clone());
        let o = Office::new("api_boss", vec![reply]).await;
        o.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::ZERO)?)).await.unwrap();
        let data = o.state.data_dir.clone();
        let files = |kind: &str| {
            let all = std::fs::read_dir(data.join("late-verdicts")).into_iter().flatten().flatten().map(|f| f.path());
            let whole = all.filter(|f| f.extension().is_some_and(|e| e == "json")).filter_map(|f| std::fs::read_to_string(f).ok());
            whole.filter(|text| text.contains(kind)).count()
        };
        let kept = || files("");
        let usage = async || {
            let sql = "SELECT count(*) FROM task_token_telemetry WHERE phase = 'planning'";
            o.state.db.call(move |conn| Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))?)).await.unwrap()
        };
        let meanwhile = async {
            while o.asked().is_empty() {
                tokio::task::yield_now().await;
            }
            let other = crate::db::open_database(&data).unwrap().conn;
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            gate.add_permits(1);
            while files(r#""phase":"planning""#) == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(usage().await, 0);
            if ends {
                o.state.orchestrator.shut_down();
            }
            o.state.orchestrator.cancel_planner(&o.session);
            other
        };
        let both = async { tokio::join!(o.say(GOAL), meanwhile) };
        let (_, other) = tokio::time::timeout(soon, both).await.expect("the planning does not end");
        // The plan may have come before the stop: then it is paid for, and kept, as well.
        let plans = files(r#""kind":"plan""#);
        assert_eq!((usage().await, files(r#""phase":"planning""#)), (0, 1), "the lock was not held");
        other.execute_batch("COMMIT").unwrap();
        if ends {
            super::late::at_start(&data, &o.state.db).await.unwrap();
        }
        let gone = async {
            while kept() > 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(soon, gone).await.expect("nobody stores the usage");
        assert_eq!((usage().await, o.asked().len()), (1, 1), "ends: {ends}");
        assert_eq!(o.cards().await.len(), plans);
        o.end().await;
    }
}

/// The plan is there while another process holds the database's write lock, and the user stops everything
/// before it can be stored. It becomes a card below the stop that starts nothing, also in a session whose
/// plans start by themselves, and whether or not its request still waits for the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_waits_when_the_user_stops_starts_nothing() {
    let soon = std::time::Duration::from_secs(60);
    for (auto, gives_up) in [(false, false), (true, false), (true, true)] {
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let mut reply = plan("codex");
        reply.gate = Some(gate.clone());
        let o = Office::new("api_boss", vec![reply]).await;
        let (data, sid) = (o.state.data_dir.clone(), o.session.clone());
        let start = move |conn: &mut rusqlite::Connection| {
            conn.busy_timeout(std::time::Duration::ZERO)?;
            Ok(conn.execute("UPDATE sessions SET require_plan_approval = ? WHERE id = ?", rusqlite::params![!auto, sid])?)
        };
        o.state.db.call(start).await.unwrap();
        let files = |kind: &str| {
            let all = std::fs::read_dir(data.join("late-verdicts")).into_iter().flatten().flatten();
            all.filter_map(|f| std::fs::read_to_string(f.path()).ok()).filter(|text| text.contains(kind)).count()
        };
        // Take the write lock before the planner receives its answer so the plan must wait in `late-verdicts`.
        let meanwhile = async {
            while o.asked().is_empty() {
                tokio::task::yield_now().await;
            }
            let other = crate::db::open_database(&data).unwrap().conn;
            other.busy_timeout(soon).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            gate.add_permits(1);
            while files(r#""kind":"plan""#) == 0 {
                tokio::task::yield_now().await;
            }
            let stopping = super::control::stop_session(&o.state, &o.session);
            if gives_up {
                let halted = stopping.await.unwrap();
                assert!(!halted.stored && halted.late.is_empty(), "{halted:?}");
                return Some(other);
            }
            // Free again as soon as the stop has its file, while the plan's request still tries.
            let let_go = async {
                while files(r#""kind":"stop""#) == 0 {
                    tokio::task::yield_now().await;
                }
                other.execute_batch("COMMIT").unwrap();
            };
            assert!(tokio::join!(stopping, let_go).0.unwrap().late.is_empty());
            None
        };
        let mut saying = Box::pin(o.say(GOAL));
        let mut meanwhile = Box::pin(meanwhile);
        let both = async {
            if gives_up {
                let (said, other) = tokio::join!(&mut saying, &mut meanwhile);
                assert!(said.is_err(), "the lock was not held");
                other.unwrap().execute_batch("COMMIT").unwrap();
            } else {
                let _ = tokio::join!(&mut saying, &mut meanwhile);
            }
            while files("") > 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(soon, both).await.expect("the plan or the stop is not stored");
        drop((saying, meanwhile));
        let sid = o.session.clone();
        let read = move |conn: &mut rusqlite::Connection| {
            Ok((
                crate::repo::list_messages(conn, &sid)?,
                crate::repo::get_session(conn, &sid)?,
                crate::repo::list_managed_runs(conn, Some(&sid))?,
            ))
        };
        let (all, session, runs) = o.state.db.call(read).await.unwrap();
        let what = format!("auto: {auto}, gives up: {gives_up}, {all:?}");
        let at = |found: &dyn Fn(&Value) -> bool| all.iter().position(found).unwrap_or_else(|| panic!("{what}"));
        let stop = at(&|m| m["content"] == "已紧急终止当前会话全部活跃执行线程。");
        let note = at(&|m| m["content"].as_str().is_some_and(|c| c.contains("在你点停止之后才到。它不会自动执行")));
        let card = at(&|m| m["type"] == "PLAN_APPROVAL_CARD");
        assert!(stop < note && note < card, "{what}");
        assert_eq!(all[card]["planPayload"]["status"], "PENDING", "{what}");
        assert_eq!((runs.len(), &session.unwrap()["planStatus"]), (0, &json!("AWAITING_PLAN_APPROVAL")), "{what}");
        assert_eq!(all.iter().filter(|m| m["planPayload"].is_object()).count(), 1, "{what}");
        o.end().await;
    }
}

/// Without a busy database, the other two deterministic orderings also start nothing:
/// 1) the plan is already stored before the user clicks stop (`auto = false`);
/// 2) the stop overtakes the request before the plan is stored (`auto = true`).
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_and_a_stop_without_a_busy_database_start_nothing() {
    // Ordering 1: plan commits before stop arrives.
    {
        let o = Office::new("api_boss", vec![plan("codex")]).await;
        o.say(GOAL).await.unwrap();
        let halted = super::control::stop_session(&o.state, &o.session).await.unwrap();
        assert!(halted.stored && halted.late.is_empty(), "{halted:?}");
        let sid = o.session.clone();
        let read = move |conn: &mut rusqlite::Connection| {
            Ok((
                crate::repo::list_messages(conn, &sid)?,
                crate::repo::get_session(conn, &sid)?,
                crate::repo::list_managed_runs(conn, Some(&sid))?,
            ))
        };
        let (all, session, runs) = o.state.db.call(read).await.unwrap();
        let card = all.iter().position(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap();
        assert!(!halted.stopped, "{halted:?}");
        assert!(!all.iter().any(|m| m["content"] == "已紧急终止当前会话全部活跃执行线程。"), "{all:?}");
        assert!(!all.iter().any(|m| m["content"].as_str().is_some_and(|c| c.contains("在你点停止之后才到"))), "{all:?}");
        assert_eq!(all[card]["planPayload"]["status"], "PENDING");
        assert_eq!((runs.len(), &session.unwrap()["planStatus"]), (0, &json!("AWAITING_PLAN_APPROVAL")));
        assert_eq!(all.iter().filter(|m| m["planPayload"].is_object()).count(), 1);
        o.end().await;
    }
    // Ordering 2: stop overtakes an auto-start request before `propose` stores the plan.
    {
        let o = Office::new("api_boss", vec![plan("codex")]).await;
        let sid = o.session.clone();
        o.state
            .db
            .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?", rusqlite::params![sid])?))
            .await
            .unwrap();
        let asked = super::stopping::Asked::now(&o.state, &o.session);
        let halted = super::control::stop_session(&o.state, &o.session).await.unwrap();
        assert!(!halted.stopped && halted.stored && halted.late.is_empty(), "{halted:?}");
        super::stopping::on_behalf(asked, o.say(GOAL)).await.unwrap();
        let sid = o.session.clone();
        let read = move |conn: &mut rusqlite::Connection| {
            Ok((
                crate::repo::list_messages(conn, &sid)?,
                crate::repo::get_session(conn, &sid)?,
                crate::repo::list_managed_runs(conn, Some(&sid))?,
            ))
        };
        let (all, session, runs) = o.state.db.call(read).await.unwrap();
        assert!(!all.iter().any(|m| m["content"] == "已紧急终止当前会话全部活跃执行线程。"), "{all:?}");
        let note =
            all.iter().position(|m| m["content"].as_str().is_some_and(|c| c.contains("在你点停止之后才到。它不会自动执行"))).unwrap();
        let card = all.iter().position(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap();
        assert!(note < card, "{all:?}");
        assert_eq!(all[card]["planPayload"]["status"], "PENDING");
        assert_eq!((runs.len(), &session.unwrap()["planStatus"]), (0, &json!("AWAITING_PLAN_APPROVAL")));
        assert_eq!(all.iter().filter(|m| m["planPayload"].is_object()).count(), 1);
        o.end().await;
    }
}

/// The user stops the planning itself while the database is busy: the click holds, and in the end the
/// session is idle and the place of the plan says that there is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_planning_that_is_stopped_while_the_database_is_busy_ends() {
    let soon = std::time::Duration::from_secs(60);
    let mut reply = plan("codex");
    reply.gate = Some(std::sync::Arc::new(tokio::sync::Semaphore::new(0)));
    let o = Office::new("api_boss", vec![reply]).await;
    o.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::ZERO)?)).await.unwrap();
    let data = o.state.data_dir.clone();
    let meanwhile = async {
        while o.asked().is_empty() {
            tokio::task::yield_now().await;
        }
        let other = crate::db::open_database(&data).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let halted = super::control::stop_session(&o.state, &o.session).await.unwrap();
        assert_eq!((halted.stopped, halted.stored, halted.told()), (true, false, None));
        other
    };
    // The place is given up only after its tries, with the lock still taken.
    let (_, other) = tokio::time::timeout(soon, async { tokio::join!(o.say(GOAL), meanwhile) }).await.expect("the planning does not end");
    other.execute_batch("COMMIT").unwrap();
    let gone = async {
        while std::fs::read_dir(data.join("late-verdicts")).unwrap().count() > 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(soon, gone).await.expect("the stop is not stored");
    let sid = o.session.clone();
    let read = move |conn: &mut rusqlite::Connection| Ok((crate::repo::list_messages(conn, &sid)?, crate::repo::get_session(conn, &sid)?));
    let (all, session) = o.state.db.call(read).await.unwrap();
    assert_eq!(session.unwrap()["planStatus"], "IDLE");
    let words: Vec<_> = all.iter().map(|m| m["content"].as_str().unwrap()).collect();
    assert!(words.ends_with(&["规划已取消，未派发任务。", "已紧急终止当前会话全部活跃执行线程。"]), "{words:?}");
    assert_eq!(o.cards().await.len(), 0);
    o.end().await;
}

/// A plan, or another version of one, that the database did not take in time: the user is told that it is
/// kept, and it comes by itself, once.
#[tokio::test(flavor = "multi_thread")]
async fn who_waits_for_a_plan_that_is_stored_late_is_told_that_it_is_kept() {
    let soon = std::time::Duration::from_secs(60);
    for again in [false, true] {
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let mut reply = plan("codex");
        reply.gate = Some(gate.clone());
        let o = Office::new("api_boss", vec![reply]).await;
        let old = if again { Some(o.card(json!({})).await) } else { None };
        o.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::ZERO)?)).await.unwrap();
        let data = o.state.data_dir.clone();
        let meanwhile = async {
            while o.asked().is_empty() {
                tokio::task::yield_now().await;
            }
            let other = crate::db::open_database(&data).unwrap().conn;
            other.busy_timeout(soon).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            gate.add_permits(1);
            other
        };
        let asking = async {
            match &old {
                Some(card) => {
                    let (status, body) = o.revise(card).await;
                    // The code by which the page knows not to say "try again".
                    assert_eq!((status, &body["code"]), (404, &json!("STORED_LATER")), "{body}");
                    body["error"].as_str().unwrap().to_string()
                }
                None => o.say(GOAL).await.unwrap_err(),
            }
        };
        let both = async { tokio::join!(asking, meanwhile) };
        let (told, other) = tokio::time::timeout(soon, both).await.expect("the planning does not end");
        assert!(told.starts_with("方案已经做好，也保住了。") && told.contains("不用重新规划") && !told.contains("内核"), "{again}: {told}");
        let fresh = async || {
            let cards = o.cards().await;
            cards
                .into_iter()
                .filter(|c| old.as_ref().is_none_or(|old| c["id"] != old["id"]))
                .filter(|c| c["planPayload"].is_object())
                .count()
        };
        assert_eq!(fresh().await, 0, "{again}: the lock was not held");
        other.execute_batch("COMMIT").unwrap();
        let gone = async {
            while std::fs::read_dir(data.join("late-verdicts")).unwrap().count() > 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(soon, gone).await.expect("the plan is not stored");
        assert_eq!(fresh().await, 1, "{again}: what was told is not true");
        o.end().await;
    }
}

// ---- the routes ----

#[tokio::test(flavor = "multi_thread")]
async fn a_session_begins_only_with_a_member_who_may_lead() {
    let o = Office::new("codex", vec![answer("好")]).await;
    o.organize(true, false, &[("claude", STAFF, None), ("codex", LEAD, None)]).await;
    let count = async || o.ask("GET", "/api/sessions", Value::Null).await.1["sessions"].as_array().unwrap().len();
    // Nobody named: the default supervisor (`claude`) is the one asked. A name the orchestrator would
    // find him by is no way round it.
    for body in
        [json!({}), json!({"supervisorAgentId": "  "}), json!({"supervisorAgentId": "claude"}), json!({"supervisorAgentId": " 克劳德 "})]
    {
        assert_eq!(o.ask("POST", "/api/sessions", body.clone()).await, (409, refused(CLAUDE)), "{body}");
    }
    assert_eq!(count().await, 1, "nothing was created");
    for lead in ["codex", "gemini"] {
        let (status, body) = o.ask("POST", "/api/sessions", json!({"supervisorAgentId": lead})).await;
        assert_eq!((status, &body["session"]["session"]["supervisorAgentId"]), (201, &json!(lead)));
    }
    assert_eq!(count().await, 3);
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_handed_only_to_a_member_who_may_lead() {
    let mut o = Office::new("codex", vec![answer("好")]).await;
    o.organize(true, false, &[("claude", STAFF, None), ("codex", LEAD, None)]).await;
    let path = format!("/api/sessions/{}", o.session);
    let before = o.session().await;
    for name in ["claude", "Claude", "克劳德"] {
        let got = o.ask("PATCH", &path, json!({"supervisorAgentId": name, "title": "没有改成"})).await;
        assert_eq!(got, (409, refused(CLAUDE)), "{name}");
    }
    assert_eq!(o.session().await, before);
    assert_eq!(o.events(), Vec::<Value>::new(), "nothing is announced");
    let (status, body) = o.ask("PATCH", &path, json!({"supervisorAgentId": "gemini"})).await;
    assert_eq!((status, &body["session"]["supervisorAgentId"]), (200, &json!("gemini")));
    assert_eq!(o.ask("PATCH", "/api/sessions/none", json!({"supervisorAgentId": "claude"})).await.0, 404);
    o.end().await;
}

// ORG-K: the switch and the members are read in the write itself, so a name as the user typed it is known
// for the member's whatever was enforced a moment ago; and the settings row going missing is no switch off.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_not_handed_over_while_the_switch_is_missing() {
    let o = Office::new("codex", vec![answer("好")]).await;
    let path = format!("/api/sessions/{}", o.session);
    let sql = async |sql: &'static str| o.state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap();
    assert_eq!(o.ask("PATCH", &path, json!({"supervisorAgentId": "gemini"})).await.0, 200, "nothing is enforced");
    o.organize(true, false, &[("claude", STAFF, None)]).await;
    for body in [json!({"supervisorAgentId": "Claude"}), json!({})] {
        let (method, path) = if body.get("supervisorAgentId").is_some() { ("PATCH", path.as_str()) } else { ("POST", "/api/sessions") };
        let body = if method == "POST" { json!({"supervisorAgentId": "克劳德"}) } else { body };
        assert_eq!(o.ask(method, path, body).await, (409, refused(CLAUDE)));
    }
    assert_eq!(sql("DELETE FROM org_settings").await, 1);
    let count = async || o.state.db.call(|conn| Ok(crate::repo::list_sessions(conn)?.len())).await.unwrap();
    let before = count().await;
    for (method, path) in [("PATCH", path.as_str()), ("POST", "/api/sessions")] {
        let (status, body) = o.ask(method, path, json!({"supervisorAgentId": "gemini"})).await;
        assert_eq!((status, &body["code"]), (409, &json!("ORG_UNREADABLE")), "{method}");
    }
    assert_eq!(count().await, before);
    o.end().await;
}

// The supervisor may not lead any more. The session can still be renamed and set up, also by a request
// that names him again, and be given to somebody who may.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_keeps_a_supervisor_who_may_not_lead_any_more() {
    let o = Office::new("codex", vec![answer("好")]).await;
    o.organize(true, false, &[("claude", LEAD, None), ("codex", STAFF, None), ("gemini", STAFF, None)]).await;
    let path = format!("/api/sessions/{}", o.session);
    for body in [
        json!({"title": "改名"}),
        json!({"requirePlanApproval": false}),
        json!({"supervisorAgentId": "codex", "title": "再改"}),
        json!({"supervisorAgentId": "Codex"}),
    ] {
        assert_eq!(o.ask("PATCH", &path, body.clone()).await.0, 200, "{body}");
    }
    assert_eq!(o.session().await["title"], "再改");
    assert_eq!(o.ask("PATCH", &path, json!({"supervisorAgentId": "gemini"})).await.0, 409);
    assert_eq!(o.ask("PATCH", &path, json!({"supervisorAgentId": "claude"})).await.0, 200);
    o.end().await;
}

// What cannot be read is no permission; only what would lead to a plan is stopped by it.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_cannot_be_read_lets_nobody_lead() {
    let o = Office::new("api_boss", vec![answer("好")]).await;
    o.organize(true, false, &EVERYBODY).await;
    spoil(&o).await;
    let path = format!("/api/sessions/{}", o.session);
    let unreadable = (409, json!({"error": UNREADABLE, "code": "ORG_UNREADABLE"}));
    assert_eq!(o.ask("POST", "/api/sessions", json!({})).await, unreadable);
    assert_eq!(o.ask("PATCH", &path, json!({"supervisorAgentId": "claude"})).await, unreadable);
    assert_eq!(o.session().await["supervisorAgentId"], "api_boss");
    assert_eq!(o.ask("PATCH", &path, json!({"title": "改名"})).await.0, 200);
    // Not the plan `finished_stage` goes on from, which would be found here and has no next stage.
    let card = o.card(json!({"planId": "plan_cccc3333"})).await;
    assert_eq!(o.revise(&card).await, unreadable);
    assert_eq!(o.cards().await, [card]);
    for goal in ["你好", GOAL] {
        assert_eq!(o.say(goal).await, Err(UNREADABLE.into()));
    }
    o.finished_stage().await;
    assert!(!o.messages().await.iter().any(|m| m["planPayload"]["previousPlanId"].is_string()));
    assert_eq!(o.asked(), Vec::<String>::new());
    // The settings and the start of the interface stay open; they name nobody as the planner.
    let (status, body) = o.ask("GET", "/api/routing-policy", Value::Null).await;
    assert_eq!((status, &body["pool"]["supervisorBest"]), (200, &Value::Null));
    let (status, body) = o.ask("GET", "/api/bootstrap", Value::Null).await;
    assert_eq!((status, &body["routingPool"]["supervisorBest"]), (200, &Value::Null));
    assert_eq!(o.ask("POST", "/api/routing-policy/simulate", json!({})).await, unreadable);
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pool_names_no_planner_who_may_not_lead() {
    let o = Office::new("codex", vec![answer("好")]).await;
    let best = async || {
        let (status, policy) = o.ask("GET", "/api/routing-policy", Value::Null).await;
        assert_eq!(status, 200);
        let (status, start) = o.ask("GET", "/api/bootstrap", Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(policy["pool"]["supervisorBest"], start["routingPool"]["supervisorBest"]);
        policy["pool"]["supervisorBest"].clone()
    };
    o.organize(true, false, &[("codex", STAFF, None)]).await;
    assert_eq!(best().await, Value::Null, "the supervisor himself, though others may");
    assert_eq!(o.ask("POST", "/api/routing-policy/simulate", json!({})).await, (409, refused(CODEX)));
    o.organize(true, false, &[("codex", LEAD, None), ("claude", STAFF, None), ("gemini", STAFF, None), ("api_boss", STAFF, None)]).await;
    assert_eq!(best().await["agentId"], "codex");
    let (status, body) = o.ask("POST", "/api/routing-policy/simulate", json!({})).await;
    assert_eq!((status, &body["report"]["supervisor"]["agentId"]), (200, &json!("codex")));
    assert_eq!(body["pool"]["supervisorBest"]["agentId"], "codex");
    o.end().await;
}

// ---- planning ----

#[tokio::test(flavor = "multi_thread")]
async fn a_supervisor_who_may_not_lead_neither_answers_nor_plans() {
    let mut o = Office::new("api_boss", vec![answer("我在。"), plan("codex")]).await;
    o.organize(true, false, &[("api_boss", STAFF, None)]).await;
    for goal in ["你好", GOAL] {
        assert_eq!(o.say(goal).await, Err(BOSS.to_string()), "{goal}");
        let events = o.events();
        assert!(events.iter().any(|e| e["type"] == "MESSAGE_ADDED" && e["message"]["content"] == BOSS), "{events:?}");
        assert!(!events.iter().any(|e| e["type"] == "SESSION_UPDATED"), "{events:?}");
    }
    assert_eq!(o.told().await, [BOSS, BOSS]);
    assert_eq!(o.asked(), Vec::<String>::new());
    assert_eq!(o.session().await["planStatus"], "IDLE");
    // The user gives him back what he needs: the same words are dealt with.
    o.organize(true, false, &[("api_boss", LEAD, None)]).await;
    assert_eq!(o.say("你好").await, Ok(()));
    assert!(o.told().await.last().unwrap().starts_with("我在。"));
    assert_eq!(o.say(GOAL).await, Ok(()));
    assert_eq!(o.cards().await[0]["planPayload"]["proposedTasks"][0]["agentId"], "codex");
    o.end().await;
}

// Not another planning's business: a message that is refused at once leaves the session's status alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_refused_at_once_does_not_end_a_planning_under_way() {
    let o = Office::new("api_boss", vec![answer("好")]).await;
    o.organize(true, false, &[("api_boss", STAFF, None)]).await;
    let sid = o.session.clone();
    o.state.db.call(move |conn| store::set_status(conn, &sid, "PLANNING", Some(40.0))).await.unwrap();
    assert!(o.say("你好").await.is_err());
    assert_eq!(o.session().await["planStatus"], "PLANNING");
    o.end().await;
}

/// The session is being planned, with a placeholder; gives its id.
async fn under_way(o: &Office) -> String {
    let sid = o.session.clone();
    let placeholder = o.state.db.call(move |conn| {
        store::set_status(conn, &sid, "PLANNING", Some(10.0))?;
        store::add_message(conn, &sid, ("api_boss", "接口主控"), "SUPERVISOR_PLAN", "正在深度思考并编排技术执行方案...")
    });
    placeholder.await.unwrap()["id"].as_str().unwrap().to_string()
}

// The position changed while the session was being planned: both steps after the first look again.
#[tokio::test(flavor = "multi_thread")]
async fn a_planning_under_way_ends_when_its_planner_may_not_lead_any_more() {
    let o = Office::new("api_boss", vec![plan("codex")]).await;
    let agents = o.state.agents(None).await.unwrap();
    o.organize(true, false, &[("api_boss", STAFF, None), ("claude", STAFF, None)]).await;

    let id = under_way(&o).await;
    let got = plans::routing_for(&o.state, &o.session, "api_boss", &agents, Level::High, Some(&id), &[]).await;
    assert_eq!(got.err().as_deref(), Some(BOSS));
    assert_eq!(o.told().await, [BOSS], "in place of the placeholder");
    assert_eq!(o.session().await["planStatus"], "IDLE");

    let id = under_way(&o).await;
    let got = plans::generate(&o.state, &o.session, drafting(&agents, "api_boss", GOAL), Some(id)).await;
    assert_eq!(got.err().as_deref(), Some(BOSS));
    assert_eq!((o.told().await, o.session().await["planStatus"].clone()), (vec![BOSS.into(), BOSS.into()], json!("IDLE")));

    // He may again, but the member who was routed to in his place may not.
    o.organize(true, false, &[("api_boss", LEAD, None), ("claude", STAFF, None)]).await;
    let id = under_way(&o).await;
    let mut input = drafting(&agents, "api_boss", GOAL);
    input.supervisor_route = Some(json!({"targetKind": "cli", "agentId": "claude", "modelId": "m"}));
    let got = plans::generate(&o.state, &o.session, input, Some(id)).await;
    assert_eq!(got.err().as_deref(), Some(CLAUDE));
    assert_eq!(o.asked(), Vec::<String>::new());
    o.end().await;
}

// The same two steps when the organization cannot be read any more: no permission, and no model is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_planning_under_way_does_not_go_on_when_the_organization_cannot_be_read() {
    let o = Office::new("api_boss", vec![plan("codex")]).await;
    let agents = o.state.agents(None).await.unwrap();
    o.organize(true, false, &EVERYBODY).await;
    let id = under_way(&o).await;
    let route = async || plans::routing_for(&o.state, &o.session, "api_boss", &agents, Level::High, Some(&id), &[]).await.err();
    let generate = async || {
        let mut input = drafting(&agents, "api_boss", GOAL);
        input.api = plans::api_planner(&o.state, None, &agents, "api_boss").await.unwrap();
        plans::generate(&o.state, &o.session, input, Some(id.clone())).await.err()
    };
    let unreadable = Some(UNREADABLE.to_string());
    spoil(&o).await;
    assert_eq!(route().await, unreadable);
    assert_eq!(generate().await, unreadable);
    assert_eq!(o.asked(), Vec::<String>::new());
    // Nothing else was in the way.
    mend(&o).await;
    assert_eq!((route().await, generate().await, o.asked().len()), (None, None, 1));
    o.end().await;
}

// ORG-K: what the user can do then. The reason names the page that turns the limits off, and after that the
// session takes the next message, although it was left saying that it plans.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_gets_out_of_a_planning_that_the_organization_stopped() {
    let o = Office::new("api_boss", vec![plan("codex")]).await;
    let agents = o.state.agents(None).await.unwrap();
    o.organize(true, false, &EVERYBODY).await;
    let id = under_way(&o).await;
    spoil(&o).await;
    let got = plans::routing_for(&o.state, &o.session, "api_boss", &agents, Level::High, Some(&id), &[]).await;
    assert_eq!(got.err().as_deref(), Some(UNREADABLE));
    assert_eq!(o.say(GOAL).await, Err(UNREADABLE.into()), "again as often as he asks, and never let through");
    assert_eq!(o.asked(), Vec::<String>::new());
    assert_eq!(o.ask("POST", "/api/org/switch-off", Value::Null).await.0, 204);
    assert_eq!(o.say(GOAL).await, Ok(()));
    assert_eq!((o.asked().len(), o.cards().await.len()), (1, 1));
    assert_eq!(o.session().await["planStatus"], "AWAITING_PLAN_APPROVAL");
    o.end().await;
}

#[test]
fn nobody_else_is_routed_to_who_may_not_lead() {
    let agent = |id: &str, model: &str| json!({"id": id, "kind": "cli", "displayName": id, "installed": true, "modelId": model});
    let agents = [agent("claude", "x-ultra"), agent("codex", "x-small"), agent("gemini", "x-think")];
    let best = |policy: Value, barred: &[&str]| {
        routing::best_supervisor("codex", &agents, &[], &policy, &Default::default(), &|id| !barred.contains(&id))
            .map(|r| r["agentId"].clone())
    };
    let preferred = json!({"supervisorPreferredModel": "x-ultra"});
    assert_eq!(best(json!({}), &[]), Some(json!("claude")));
    assert_eq!(best(json!({}), &["claude"]), Some(json!("gemini")));
    assert_eq!(best(preferred.clone(), &["claude"]), Some(json!("gemini")));
    // A preferred model of a provider the first look leaves out.
    let mut wide = agents.to_vec();
    wide.push(json!({"id": "api_x", "kind": "api", "displayName": "x", "installed": true, "modelId": "far"}));
    let far = |barred: &str| {
        let policy = json!({"supervisorPreferredModel": "far"});
        routing::best_supervisor("codex", &wide, &[], &policy, &Default::default(), &|id| id != barred).unwrap()["agentId"].clone()
    };
    assert_eq!((far(""), far("api_x")), (json!("api_x"), json!("claude")));
    assert_eq!(best(json!({}), &["claude", "gemini"]), Some(json!("codex")));
    assert_eq!(best(json!({}), &["claude", "gemini", "codex"]), None);
}

// The planning itself: a stronger model of somebody who may not lead is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_route_and_the_preview_of_a_plan_keep_to_the_positions() {
    let o = Office::new("codex", vec![answer("好")]).await;
    let agent =
        |id: &str, model: &str| json!({"id": id, "name": id, "kind": "cli", "displayName": id, "installed": true, "modelId": model});
    let agents = [agent("claude", "x-ultra"), agent("codex", "x-small"), agent("gemini", "x:free")];
    let routes = async || {
        let r = plans::routing_for(&o.state, &o.session, "codex", &agents, Level::High, None, &[]).await.unwrap();
        let id = |route: &Option<Value>| route.as_ref().map(|r| r["agentId"].as_str().unwrap().to_string());
        (id(&r.supervisor_route), id(&r.worker_preview))
    };
    let two = |a: &str, b: Option<&str>| (Some(a.to_string()), b.map(str::to_string));
    assert_eq!(routes().await, two("claude", Some("gemini")));
    o.organize(true, false, &[("claude", STAFF, None), ("gemini", NAMED, None)]).await;
    assert_eq!(routes().await, two("codex", Some("claude")));
    // Nobody is left, and the supervisor is not put in their place.
    o.organize(true, false, &[("claude", IDLE, None), ("gemini", NAMED, None)]).await;
    assert_eq!(routes().await, two("claude", None));
    // G1: only who reports to him.
    o.organize(true, true, &[("claude", LEAD, Some("codex")), ("gemini", LEAD, None)]).await;
    assert_eq!(routes().await, two("claude", Some("claude")));
    let org = org_now(&o).await;
    assert!(planners(Some(&org), &agents, "codex")("codex") && !planners(None, &agents, "codex")("codex"));
    o.end().await;
}

// The fallback the user names by its provider is still a member's.
#[tokio::test(flavor = "multi_thread")]
async fn the_preview_does_not_reach_a_member_through_his_provider() {
    let o = Office::new("codex", vec![answer("好")]).await;
    let (agents, secrets) = (o.state.agents(None).await.unwrap(), o.state.secrets.clone());
    let providers = o.state.db.call(move |conn| crate::repo::routing_providers(conn, &secrets)).await.unwrap();
    let policy = json!({"enabled": true, "manualFallback": {"targetKind": "api", "providerId": "prov_stub", "modelId": "stub-model"}});
    let preview = async || plan_gate::worker_preview(&org_now(&o).await, "codex", &agents, &providers, &policy).unwrap()["agentId"].clone();
    assert_eq!(preview().await, "api_boss");
    o.organize(true, false, &[("api_boss", LEAD, None)]).await;
    assert_eq!(preview().await, "api_boss");
    o.organize(true, false, &[("api_boss", NAMED, None), ("claude", IDLE, None)]).await;
    assert_eq!(preview().await, "gemini");
    o.end().await;
}

/// The members a planning prompt lists.
fn listed(request: &str) -> Vec<&'static str> {
    ["claude", "codex", "gemini", "api_boss"].into_iter().filter(|id| request.contains(&format!("\\n- {id} ("))).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_planner_is_told_only_of_members_who_may_be_given_work() {
    for (subtree, members, expected) in [
        (false, vec![("api_boss", LEAD, None), ("claude", IDLE, None), ("codex", NAMED, None)], "gemini"),
        (
            true,
            vec![("api_boss", LEAD, None), ("claude", LEAD, None), ("codex", LEAD, Some("api_boss")), ("gemini", NAMED, Some("codex"))],
            "codex",
        ),
    ] {
        let o = Office::new("api_boss", vec![plan(expected)]).await;
        o.organize(true, subtree, &members).await;
        assert_eq!(o.say(GOAL).await, Ok(()));
        assert_eq!(listed(&o.asked()[0]), [expected]);
        assert_eq!(o.cards().await[0]["planPayload"]["proposedTasks"][0]["agentId"], expected);
        o.end().await;
    }
}

// Nobody is left to plan for. What came of it before: the local template gave the task to the
// supervisor; a model's answer was "wrong" whomever it named; and the supervisor stood in as the only
// candidate. Now no model is asked and the user is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_without_anybody_to_do_it_is_not_begun() {
    let nobody = [("claude", NAMED, None), ("codex", IDLE, None), ("gemini", NAMED, None)];
    let mut o = Office::new("api_boss", vec![plan("codex")]).await;
    o.organize(true, false, &nobody).await;
    assert_eq!(o.say(GOAL).await, Err(NO_WORKERS.to_string()));
    let events = o.events();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["content"] == NO_WORKERS && e["message"]["streaming"] == false)
    );
    assert_eq!((o.told().await, o.cards().await), (vec![NO_WORKERS.to_string()], vec![]));
    assert_eq!(o.asked(), Vec::<String>::new());
    let session = o.session().await;
    assert_eq!((&session["planStatus"], &session["progress"]), (&json!("IDLE"), &json!(0)));
    let agents = o.state.agents(Some("api_boss".into())).await.unwrap();
    assert!(agents.iter().all(|a| a["status"] != "PLANNING"), "{agents:?}");
    o.end().await;
}

// The same beside a due sentence that waits: the session goes back to that, not to a plan.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_beside_a_due_sentence_leaves_it_waiting() {
    let nobody = [("codex", NAMED, None), ("gemini", IDLE, None), ("api_boss", NAMED, None)];
    let o = Office::new("claude", vec![answer("好")]).await;
    o.organize(true, false, &nobody).await;
    o.card(json!({ "heldTurn": { "supervisorId": "claude" } })).await;
    assert_eq!(o.say("你好").await, Err(NO_WORKERS.to_string()));
    assert_eq!(o.session().await["planStatus"], "AWAITING_TURN_START");
    assert_eq!(o.cards().await[0]["planPayload"]["status"], "PENDING");
    assert!(o.state.orchestrator.registry().all().is_empty());
    o.end().await;
}

// The answer did not come, so the local template would have planned: with the placeholder the direct
// answer left, and with the supervisor himself for the task.
#[tokio::test(flavor = "multi_thread")]
async fn the_template_gives_no_task_to_a_supervisor_nobody_works_for() {
    let nobody = [("codex", NAMED, None), ("gemini", IDLE, None), ("api_boss", NAMED, None)];
    let o = Office::new("claude", vec![answer("好")]).await;
    o.organize(true, false, &nobody).await;
    assert_eq!(o.say("你好").await, Err(NO_WORKERS.to_string()));
    assert_eq!((o.told().await, o.cards().await), (vec![NO_WORKERS.to_string()], vec![]));
    assert_eq!(o.session().await["planStatus"], "IDLE");
    // A card that waits, or work under way, is what the session goes back to.
    o.card(json!({})).await;
    assert!(o.say("你好").await.is_err());
    assert_eq!(o.session().await["planStatus"], "AWAITING_PLAN_APPROVAL");
    let sid = o.session.clone();
    let thread = json!({"sessionId": sid, "agentId": "codex", "agentName": "小码", "title": "t", "status": "RUNNING"});
    o.state.db.call(move |conn| runs::create_thread(conn, &thread)).await.unwrap();
    assert!(o.say("你好").await.is_err());
    assert_eq!(o.session().await["planStatus"], "EXECUTING");
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_supervisor_alone_plans_for_himself_only_if_he_may_be_given_work() {
    let o = Office::new("claude", vec![answer("好")]).await;
    let alone = [json!({"id": "claude", "name": "claude", "displayName": "克劳德", "kind": "cli", "installed": true})];
    let refused = DraftError::Refused(NO_WORKERS.into());
    for (subtree, position, goes) in [(false, LEAD, true), (true, LEAD, false), (false, NAMED, false), (false, IDLE, false)] {
        o.organize(true, subtree, &[("claude", position, None)]).await;
        for goal in ["你好", GOAL] {
            let drafted = draft(&drafting(&alone, "claude", goal), &org_now(&o).await).await;
            match drafted {
                Ok(planned) => assert!(goes && (goal == GOAL || planned.draft.proposed_tasks[0]["agentId"] == "claude")),
                Err(e) => assert!(!goes && e == refused, "{e:?}"),
            }
        }
    }
    // Nobody at all is not the positions' doing.
    let none = draft(&drafting(&[], "claude", GOAL), &org_now(&o).await).await;
    assert_eq!(none.unwrap().info["source"], "blocked");
    o.end().await;
}

// G1 asks who reports to the member the orchestrator finds, however the session names him.
#[tokio::test(flavor = "multi_thread")]
async fn a_supervisor_plans_for_those_below_him_however_he_is_named() {
    let o = Office::new("claude", vec![answer("好")]).await;
    let agents = o.state.agents(None).await.unwrap();
    o.organize(true, true, &[("claude", LEAD, None), ("codex", LEAD, Some("claude"))]).await;
    let org = org_now(&o).await;
    for name in ["claude", "Claude", "克劳德"] {
        let drafted = draft(&drafting(&agents, name, "你好"), &org).await;
        assert_eq!(drafted.map(|p| p.draft.proposed_tasks[0]["agentId"].clone()), Ok(json!("codex")), "{name}");
    }
    o.end().await;
}

// The tool-free Claude CLI plans for a supervisor who cannot: only if its position lets it lead.
#[tokio::test(flavor = "multi_thread")]
async fn claude_does_not_stand_in_as_the_planner_when_it_may_not_lead() {
    let o = Office::new("codex", vec![answer("好")]).await;
    let agents = o.state.agents(None).await.unwrap();
    let said = async |position: u64| {
        o.organize(true, false, &[("claude", position, None)]).await;
        let planned = draft(&drafting(&agents, "codex", GOAL), &org_now(&o).await).await.unwrap();
        assert_eq!(planned.info["source"], "blocked");
        planned.diagnostics.join("\n")
    };
    let started = "Claude CLI 启动失败";
    let (barred, free) = (said(STAFF).await, said(LEAD).await);
    assert!(barred.contains(CLAUDE) && !barred.contains(started), "{barred}");
    assert!(!free.contains(CLAUDE) && free.contains(started), "{free}");
    o.end().await;
}

// ---- a card, and the next stage ----

#[tokio::test(flavor = "multi_thread")]
async fn a_card_is_not_replaced_when_the_session_may_not_plan() {
    let o = Office::new("api_boss", vec![plan("codex")]).await;
    let card = o.card(json!({})).await;
    let before = o.messages().await;
    let nobody = json!({"error": NO_WORKERS, "code": "ORG_NO_WORKERS"});
    for (members, body) in [
        (vec![("api_boss", STAFF, None)], refused(BOSS)),
        (vec![("claude", NAMED, None), ("codex", NAMED, None), ("gemini", IDLE, None)], nobody),
    ] {
        o.organize(true, false, &members).await;
        assert_eq!(o.revise(&card).await, (409, body));
        assert_eq!((o.messages().await, o.asked().len()), (before.clone(), 0), "the card waits as it did");
    }
    o.organize(true, false, &EVERYBODY).await;
    assert_eq!(o.revise(&card).await, (200, json!({"ok": true})));
    let cards = o.cards().await;
    assert_eq!(cards.iter().map(|c| c["planPayload"]["status"].clone()).collect::<Vec<_>>(), ["REVISION_REQUESTED", "PENDING"]);
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_says_why_it_does_not_come() {
    let mut o = Office::new("claude", vec![answer("好")]).await;
    o.organize(true, false, &[("claude", STAFF, None)]).await;
    let before = o.session().await;
    // A plan without another stage has nothing to say.
    o.card(json!({"planId": "plan_bbbb2222", "status": "APPROVED"})).await;
    super::stages::offer_next(&o.state, &o.session, "run_plan_bbbb2222", "abc").await;
    assert_eq!(o.events(), Vec::<Value>::new());
    o.finished_stage().await;
    let told = format!("下一阶段的方案没有生成：{CLAUDE}");
    let events = o.events();
    assert_eq!(events.len(), 1);
    assert_eq!((&events[0]["type"], &events[0]["message"]["content"]), (&json!("MESSAGE_ADDED"), &json!(told)));
    assert_eq!(o.messages().await.last().unwrap()["content"], told);
    assert_eq!((o.cards().await.len(), &o.session().await["planStatus"]), (2, &before["planStatus"]));
    // It was not offered, so it still can be.
    o.organize(true, false, &[("claude", LEAD, None)]).await;
    super::stages::offer_next(&o.state, &o.session, "run_plan_aaaa1111", "abc").await;
    let next = o.cards().await.pop().unwrap();
    assert_eq!((&next["planPayload"]["status"], &next["planPayload"]["previousPlanId"]), (&json!("PENDING"), &json!("plan_aaaa1111")));
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_does_not_come_while_the_organization_cannot_be_read() {
    let o = Office::new("claude", vec![answer("好")]).await;
    o.organize(true, false, &EVERYBODY).await;
    spoil(&o).await;
    o.finished_stage().await;
    assert_eq!(o.cards().await.len(), 1, "only the finished stage's own");
    assert_eq!(o.told().await.last().unwrap(), &format!("下一阶段的方案没有生成：{UNREADABLE}"));
    // It was not offered, so it still can be; the user is asked as always.
    mend(&o).await;
    super::stages::offer_next(&o.state, &o.session, "run_plan_aaaa1111", "abc").await;
    let next = o.cards().await.pop().unwrap();
    assert_eq!((&next["planPayload"]["status"], &next["planPayload"]["previousPlanId"]), (&json!("PENDING"), &json!("plan_aaaa1111")));
    o.end().await;
}

// R9-R: the answer of the approval itself. The card stays as it is, and no run is on record.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_waits_when_the_organization_lets_no_run_begin() {
    let o = Office::new("claude", vec![answer("好")]).await;
    // A project a run can start on: where none can, the approval is told that first.
    let sid = o.session.clone();
    let session = o.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let project = Path::new(session["workspacePath"].as_str().unwrap());
    let own = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "first"];
    for args in [&["init", "-q", "-b", "main"][..], &["add", "."], &own] {
        super::local_run_tests::git(project, args).await;
    }
    o.organize(true, false, &EVERYBODY).await;
    let task =
        json!({"id": "b", "agentId": "codex", "agentName": "小码", "title": "b", "executionSpec": "写入", "targetFiles": ["src/b.ts"]});
    let card = o.card(json!({"proposedTasks": [task]})).await;
    let path = format!("/api/sessions/{}/plan", o.session);
    let approve = async || {
        let (_, shown) = o.ask("GET", &format!("{path}/plan_aaaa1111/card?messageId={}", card["id"].as_str().unwrap()), json!(null)).await;
        let body = json!({"planId": "plan_aaaa1111", "messageId": card["id"], "revisionCount": 0, "shown": shown["digest"]});
        o.ask("POST", &format!("{path}/approve"), body).await
    };
    let waits = async || {
        assert_eq!(o.cards().await, std::slice::from_ref(&card));
        let count = "SELECT count(*) FROM app_settings WHERE key LIKE 'orchestration_run:%'";
        assert_eq!(o.state.db.call(move |conn| Ok(conn.query_row(count, [], |r| r.get::<_, i64>(0))?)).await.unwrap(), 0);
    };
    spoil(&o).await;
    let error = format!("没有派工，方案还在等你批准。“b”：{UNREADABLE}");
    assert_eq!(approve().await, (409, json!({"error": error, "code": "ORG_UNREADABLE", "refusals": []})));
    waits().await;
    mend(&o).await;
    let lose =
        "PRAGMA foreign_keys = OFF; UPDATE org_members SET position_id = 'pos.gone' WHERE agent_id = 'claude'; PRAGMA foreign_keys = ON;";
    o.state.db.call(move |conn| Ok(conn.execute_batch(lose)?)).await.unwrap();
    let (status, body) = approve().await;
    assert_eq!((status, &body["code"]), (409, &json!("ORG_POSITION_LOST")));
    assert!(body["error"].as_str().unwrap().contains("“克劳德”的职位在组织架构里找不到了"), "{body}");
    waits().await;
    o.end().await;
}

// ---- nothing forgotten ----

// Every place that asks a supervisor's model, or lets somebody lead a session. A new one fails here until
// somebody has decided whether P1 is asked before it.
#[test]
fn every_place_a_supervisor_acts_is_known() {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((name, text.split("\nmod tests {").next().unwrap().to_string()));
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &src, &mut files);
    files.retain(|(name, _)| !name.ends_with("tests.rs"));
    files.sort_unstable();
    let places = |pattern: &str| -> Vec<(&str, usize)> {
        let pattern = regex::Regex::new(pattern).unwrap();
        files.iter().map(|(name, text)| (name.as_str(), pattern.find_iter(text).count())).filter(|(_, n)| *n > 0).collect()
    };
    // Asked before it: the direct answer (`may_begin`), the draft (`may_go_on` in `generate`).
    assert_eq!(places(r"\bdirect::reply\("), [("orchestrator/chat.rs", 1)]);
    assert_eq!(places(r"\bplanner::build_draft\("), [("orchestrator/plans.rs", 1)]);
    // Not asked: folding the conversation (`compact.rs` says why), its definition included.
    assert_eq!(places(r"\bfast_inference\("), [("orchestrator/compact.rs", 2)]);
    // Asked in the route. Not asked for the first session of an empty database: the kernel has to start,
    // and planning in it asks.
    assert_eq!(places(r"\brepo::create_session\("), [("routes.rs", 1)]);
    assert_eq!(places(r"\brepo::ensure_default_session\("), [("code_index/routes.rs", 1), ("main.rs", 1), ("routes.rs", 1)]);
    assert_eq!(places(r"\brepo::update_session\("), [("routes.rs", 1)]);
    // What each of them asks.
    assert_eq!(
        places(r"\bsupervise::permitted\("),
        [("orchestrator/plan_gate.rs", 3), ("orchestrator/planner.rs", 1), ("orchestrator/stages.rs", 1), ("plan_routes.rs", 1)]
    );
    // The two routes that choose a supervisor ask in their own write.
    assert_eq!(places(r"\bsupervise::may_take_over\("), [("routes.rs", 2)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_conversation_is_folded_whoever_leads() {
    let o = Office::new("api_boss", vec![answer("好")]).await;
    o.organize(true, false, &[("api_boss", STAFF, None)]).await;
    assert_eq!(o.say("/compact").await, Ok(()));
    assert!(o.told().await[0].contains("尚无需额外压缩"));
    let (status, _) = o.ask("POST", &format!("/api/sessions/{}/compact", o.session), Value::Null).await;
    assert_eq!(status, 200);
    o.end().await;
}

// ---- what a click on a card is answered ----

// The answer to the click names every task and which limit it was, for the page.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_against_a_position_is_answered_with_every_refusal() {
    let o = Office::new("claude", vec![answer("好")]).await;
    o.organize(true, false, &[("claude", LEAD, None), ("codex", IDLE, None)]).await;
    let task = |id: &str, agent: &str| {
        json!({"id": id, "agentId": agent, "agentName": agent, "title": id, "executionSpec": "做", "role": "implement",
        "targetFiles": [format!("src/{id}.ts")], "writeScope": [format!("src/{id}.ts")], "dependsOn": [], "acceptanceCriteria": ["有"]})
    };
    let card = o.card(json!({"proposedTasks": [task("a", "gemini"), task("b", "gemini")]})).await;
    let chosen = json!({"editedTasks": [task("a", "codex"), task("b", "codex")]});
    let sid = o.session.clone();
    let shown =
        super::shown::plan_card(&o.state, &sid, "plan_aaaa1111", card["id"].as_str(), &chosen).await.map_err(|e| e.message).unwrap();
    let mut request = json!({"planId": "plan_aaaa1111", "messageId": card["id"], "revisionCount": 0, "shown": shown["digest"]});
    request["editedTasks"] = chosen["editedTasks"].clone();
    let (status, body) = o.ask("POST", &format!("/api/sessions/{sid}/plan/approve"), request).await;
    assert_eq!((status, &body["code"]), (409, &json!("ORG_ASSIGNMENT_REFUSED")), "{body}");
    assert_eq!(body["refusals"], shown["limits"]["refused"]);
    let refusals = body["refusals"].as_array().unwrap();
    assert_eq!(
        refusals.iter().map(|r| (&r["taskId"], &r["agentId"], &r["rule"])).collect::<Vec<_>>(),
        [(&json!("a"), &json!("codex"), &json!("P4")), (&json!("b"), &json!("codex"), &json!("P4"))]
    );
    assert_eq!(o.cards().await[0]["planPayload"]["status"], "PENDING");
    o.end().await;
}

// ---- the end of a planning that comes to nothing ----

/// Waits until everybody is told that the session stands at `status`; before that it has to be stored.
async fn until_told(o: &mut Office, status: &str) {
    let there = async {
        while !o.events().iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == status) {
            tokio::task::yield_now().await;
        }
    };
    let told = tokio::time::timeout(std::time::Duration::from_secs(60), there).await;
    assert!(told.is_ok(), "nobody is told that the session stands at {status}");
    assert_eq!(o.session().await["planStatus"], status);
}

/// The planning alone is cancelled, or whoever waits for it goes away: nobody else says what becomes of the session.
/// A card of an earlier plan still waits for the user.
#[tokio::test(flavor = "multi_thread")]
async fn a_planning_that_is_cancelled_puts_its_session_back() {
    for (asked_for, left) in
        ["a plan", "a plan beside a card", "a plan beside a sentence", "another version"].into_iter().flat_map(|a| [(a, false), (a, true)])
    {
        let rests = match asked_for {
            "a plan beside a card" => "AWAITING_PLAN_APPROVAL",
            "a plan beside a sentence" => "AWAITING_TURN_START",
            _ => "IDLE",
        };
        let held = if asked_for == "a plan beside a sentence" { json!({ "heldTurn": { "supervisorId": "codex" } }) } else { json!({}) };
        let mut reply = plan("codex");
        reply.gate = Some(std::sync::Arc::new(tokio::sync::Semaphore::new(0)));
        let mut o = Office::new("api_boss", vec![reply]).await;
        let old = if asked_for == "a plan" { None } else { Some(o.card(held).await) };
        let again = old.as_ref().filter(|_| asked_for == "another version");
        {
            let request = |card: &Value| super::plan_revise::CardRequest {
                plan_id: card["planPayload"]["planId"].as_str().unwrap().into(),
                message_id: card["id"].as_str().map(str::to_string),
                text: Some("换个文件名".into()),
            };
            let asking = async {
                match again {
                    Some(card) => super::plan_revise::revise(&o.state, &o.session, request(card)).await.map_err(|e| e.message),
                    None => o.say(GOAL).await,
                }
            };
            let mut asking = Box::pin(asking);
            let asked = async {
                while o.asked().is_empty() {
                    tokio::task::yield_now().await;
                }
            };
            tokio::select! {
                got = &mut asking => panic!("over already: {got:?}"),
                () = asked => {}
            }
            assert_eq!(o.session().await["planStatus"], "PLANNING");
            if !left {
                assert!(o.state.orchestrator.cancel_planner(&o.session));
                assert_eq!(asking.await, Ok(()));
                assert_eq!(o.session().await["planStatus"], rests, "{asked_for}");
            }
        }
        until_told(&mut o, rests).await;
        o.end().await;
    }
}

/// The organization cannot be read any more when the session has just begun to be planned.
#[tokio::test(flavor = "multi_thread")]
async fn a_planning_that_fails_puts_its_session_back() {
    for again in [false, true] {
        let o = Office::new("api_boss", vec![plan("codex")]).await;
        o.organize(true, false, &EVERYBODY).await;
        let old = if again { Some(o.card(json!({})).await) } else { None };
        let sql = "CREATE TRIGGER spoil AFTER UPDATE OF plan_status ON sessions WHEN NEW.plan_status = 'PLANNING'
                   BEGIN UPDATE org_positions SET grants_json = json_object('was', json(grants_json)); END";
        o.state.db.call(move |conn| Ok(conn.execute_batch(sql)?)).await.unwrap();
        match &old {
            Some(card) => assert_eq!(o.revise(card).await.0, 404),
            None => assert!(o.say(GOAL).await.is_err()),
        }
        assert_eq!((o.session().await["planStatus"].clone(), o.asked().len()), (json!("IDLE"), 0), "again: {again}");
        o.end().await;
    }
}

/// K12-1: When `may_go_on` cannot read the organization (corrupt -> `ORG_UNREADABLE`, busy -> `ORG_NOT_READ`),
/// the placeholder is replaced with the truthful reason (never "position refused"), the session leaves
/// `PLANNING`, and both `MESSAGE_UPDATED` (`streaming: false`) and `SESSION_UPDATED` are emitted.
#[tokio::test(flavor = "multi_thread")]
async fn a_placeholder_never_stays_planning_when_organization_is_unreadable() {
    use crate::org::unreadable::NOT_READ;
    use crate::org::unreadable_tests::{fail_reading, read_again};
    use rusqlite::ffi::SQLITE_BUSY;

    for (busy, expected) in [(false, UNREADABLE), (true, NOT_READ)] {
        let mut o = Office::new("api_boss", vec![plan("codex")]).await;
        let agents = o.state.agents(None).await.unwrap();
        o.organize(true, false, &EVERYBODY).await;

        // Exit 1: `plans::routing_for` -> `plan_gate::may_go_on` (`Applied::now` error)
        let id = under_way(&o).await;
        let _ = o.events();
        if busy {
            o.state
                .db
                .call(|conn| {
                    fail_reading(conn, "org_departments", SQLITE_BUSY);
                    Ok(())
                })
                .await
                .unwrap();
        } else {
            spoil(&o).await;
        }
        let got = plans::routing_for(&o.state, &o.session, "api_boss", &agents, Level::High, Some(&id), &[]).await;
        assert_eq!(got.err().as_deref(), Some(expected), "routing_for busy={busy}");
        let msg = o.messages().await.into_iter().find(|m| m["id"] == id).unwrap();
        assert_eq!(msg["content"], expected, "routing_for placeholder busy={busy}");
        assert!(!msg["content"].as_str().unwrap().contains("不允许当主控"), "must not blame position refusal");
        assert_eq!(o.session().await["planStatus"], "IDLE", "routing_for session busy={busy}");
        let events = o.events();
        assert!(
            events.iter().any(|e| e["type"] == "MESSAGE_UPDATED"
                && e["message"]["id"] == id
                && e["message"]["content"] == expected
                && e["message"]["streaming"] == false),
            "routing_for MESSAGE_UPDATED busy={busy}: {events:?}"
        );
        assert!(
            events.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == "IDLE"),
            "routing_for SESSION_UPDATED busy={busy}: {events:?}"
        );

        // Exit 2: `plans::generate` -> `plan_gate::may_go_on` (`Applied::now` error)
        let id2 = under_way(&o).await;
        let _ = o.events();
        let mut input = drafting(&agents, "api_boss", GOAL);
        input.api = plans::api_planner(&o.state, None, &agents, "api_boss").await.unwrap();
        let got = plans::generate(&o.state, &o.session, input, Some(id2.clone())).await;
        assert_eq!(got.err().as_deref(), Some(expected), "generate busy={busy}");
        let msg2 = o.messages().await.into_iter().find(|m| m["id"] == id2).unwrap();
        assert_eq!(msg2["content"], expected, "generate placeholder busy={busy}");
        assert!(!msg2["content"].as_str().unwrap().contains("不允许当主控"), "must not blame position refusal");
        assert_eq!(o.session().await["planStatus"], "IDLE", "generate session busy={busy}");
        let events = o.events();
        assert!(
            events.iter().any(|e| e["type"] == "MESSAGE_UPDATED"
                && e["message"]["id"] == id2
                && e["message"]["content"] == expected
                && e["message"]["streaming"] == false),
            "generate MESSAGE_UPDATED busy={busy}: {events:?}"
        );
        assert!(
            events.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == "IDLE"),
            "generate SESSION_UPDATED busy={busy}: {events:?}"
        );
        assert_eq!(o.asked(), Vec::<String>::new());

        if busy {
            o.state
                .db
                .call(|conn| {
                    read_again(conn, "org_departments");
                    Ok(())
                })
                .await
                .unwrap();
        } else {
            mend(&o).await;
        }
        o.end().await;
    }
}

/// K12-1: Every non-org DB exit after a placeholder exists (`routing_for` policy/providers read,
/// `chat::answer_or_plan` `api_planner`, `plan_revise::plan_again` `api_planner` and `said_by`)
/// replaces the placeholder, resets the session status, and emits `MESSAGE_UPDATED` + `SESSION_UPDATED`.
#[tokio::test(flavor = "multi_thread")]
async fn every_db_exit_after_placeholder_closes_it_and_resets_session() {
    use rusqlite::ffi::SQLITE_IOERR;
    use rusqlite::functions::FunctionFlags;

    // 1. `plans::routing_for` DB error on `providers` when `placeholder` is `Some(id)` (e.g. from `direct::Outcome::Plan`).
    {
        let mut o = Office::new("api_boss", vec![plan("codex")]).await;
        let agents = o.state.agents(None).await.unwrap();
        let id = under_way(&o).await;
        let _ = o.events();
        let flags = FunctionFlags::SQLITE_UTF8;
        o.state
            .db
            .call(move |conn| {
                conn.create_scalar_function("fail_providers", 0, flags, |_| -> rusqlite::Result<i64> {
                    Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(SQLITE_IOERR), None))
                })?;
                conn.execute_batch(
                    "ALTER TABLE providers RENAME TO providers_kept;
                     CREATE VIEW providers AS SELECT * FROM providers_kept WHERE fail_providers() = 0;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let err = plans::routing_for(&o.state, &o.session, "api_boss", &agents, Level::High, Some(&id), &[]).await.err().unwrap();
        let msg = o.messages().await.into_iter().find(|m| m["id"] == id).unwrap();
        assert_eq!(msg["content"], err, "routing_for DB error must replace placeholder");
        assert_ne!(msg["content"], "正在深度思考并编排技术执行方案...");
        assert_eq!(o.session().await["planStatus"], "IDLE");
        let events = o.events();
        assert!(events.iter().any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == id && e["message"]["streaming"] == false));
        assert!(events.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == "IDLE"));
        assert_eq!(o.asked(), Vec::<String>::new());
        o.end().await;
    }

    // 2. `chat::answer_or_plan` DB error in `api_planner` right after placeholder is inserted.
    // 3. `plan_revise::plan_again` DB error in `api_planner` right after placeholder is inserted.
    for revise in [false, true] {
        let mut o = Office::new("api_boss", vec![plan("codex")]).await;
        let old = if revise { Some(o.card(json!({})).await) } else { None };
        let _ = o.events();
        let flags = FunctionFlags::SQLITE_UTF8;
        o.state
            .db
            .call(move |conn| {
                conn.create_scalar_function("fail_if_placeholder", 1, flags, |ctx| -> rusqlite::Result<i64> {
                    if ctx.get::<i64>(0)? > 0 {
                        Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(SQLITE_IOERR), None))
                    } else {
                        Ok(0)
                    }
                })?;
                conn.execute_batch(
                    "ALTER TABLE providers RENAME TO providers_kept;
                     CREATE VIEW providers AS
                     SELECT * FROM providers_kept
                     WHERE fail_if_placeholder((SELECT count(*) FROM messages WHERE type = 'SUPERVISOR_PLAN')) = 0;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let err = match &old {
            Some(card) => {
                let (status, body) = o.revise(card).await;
                assert_eq!(status, 404, "{body}");
                body["error"].as_str().unwrap().to_string()
            }
            None => o.say(GOAL).await.unwrap_err(),
        };
        let placeholder = o.messages().await.into_iter().find(|m| m["type"] == "SUPERVISOR_PLAN").expect("placeholder created");
        assert_eq!(placeholder["content"], err, "revise={revise}");
        assert!(!placeholder["content"].as_str().unwrap().contains("正在"), "revise={revise}: {placeholder}");
        assert_eq!(o.session().await["planStatus"], "IDLE", "revise={revise}");
        let events = o.events();
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == placeholder["id"] && e["message"]["streaming"] == false),
            "revise={revise}: {events:?}"
        );
        assert!(
            events.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == "IDLE"),
            "revise={revise}: {events:?}"
        );
        assert_eq!(o.asked(), Vec::<String>::new());
        o.end().await;
    }

    // 4. `chat::answer_or_plan` DB error in `repo::list_memories` after `direct::reply` handed back `Outcome::Plan(id)`.
    {
        let mut o = Office::new("api_boss", vec![answer("")]).await;
        let _ = o.events();
        o.state.db.call(|conn| Ok(conn.execute_batch("DROP TABLE project_memories")?)).await.unwrap();
        let err = o.say("你好").await.unwrap_err();
        let placeholder = o.messages().await.into_iter().find(|m| m["type"] == "SUPERVISOR_PLAN").expect("placeholder created");
        assert_eq!(placeholder["content"], err);
        assert!(!placeholder["content"].as_str().unwrap().contains("正在"));
        assert_eq!(o.session().await["planStatus"], "IDLE");
        let events = o.events();
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == placeholder["id"] && e["message"]["streaming"] == false)
        );
        assert!(events.iter().any(|e| e["type"] == "SESSION_UPDATED" && e["session"]["planStatus"] == "IDLE"));
        assert_eq!(o.asked().len(), 1, "only direct reply asked; no planning request sent");
        o.end().await;
    }
}

/// K12-1: When the database is broken so even updating the placeholder fails, the kernel does NOT
/// pretend it succeeded (no `MESSAGE_UPDATED`), records a `late::Record::Closed` file, and on next
/// startup (`late::at_start` + `runs::put_back_working_sessions`) cleans up both the placeholder and
/// the session status.
#[tokio::test(flavor = "multi_thread")]
async fn when_database_cannot_update_placeholder_next_start_cleans_it_up() {
    let mut o = Office::new("api_boss", vec![plan("codex")]).await;
    let agents = o.state.agents(None).await.unwrap();
    o.organize(true, false, &EVERYBODY).await;
    let id = under_way(&o).await;
    spoil(&o).await;
    o.state
        .db
        .call(|conn| {
            conn.execute_batch("CREATE TRIGGER block_msg_update BEFORE UPDATE ON messages BEGIN SELECT RAISE(ABORT, 'disk broken'); END")?;
            Ok(())
        })
        .await
        .unwrap();
    let _ = o.events();
    let mut input = drafting(&agents, "api_boss", GOAL);
    input.api = plans::api_planner(&o.state, None, &agents, "api_boss").await.unwrap();
    let got = plans::generate(&o.state, &o.session, input, Some(id.clone())).await;
    assert_eq!(got.err().as_deref(), Some(UNREADABLE));

    // Did not pretend it succeeded while DB was broken.
    let events = o.events();
    assert!(!events.iter().any(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == id), "must not pretend: {events:?}");
    let before_restart = o.messages().await.into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(before_restart["content"], "正在深度思考并编排技术执行方案...");
    assert_eq!(o.session().await["planStatus"], "PLANNING");

    // Shut down current kernel's background retry, repair DB, and run next-start recovery.
    o.state.orchestrator.shut_down();
    o.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER block_msg_update")?)).await.unwrap();
    let data = o.state.data_dir.clone();
    super::late::at_start(&data, &o.state.db).await.unwrap();
    o.state.db.call(|conn| runs::put_back_working_sessions(conn, |_| true)).await.unwrap();

    let after_restart = o.messages().await.into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(after_restart["content"], UNREADABLE, "next start must replace the placeholder");
    assert_eq!(o.session().await["planStatus"], "IDLE", "next start must reset PLANNING status");
    assert_eq!(std::fs::read_dir(data.join("late-verdicts")).unwrap().count(), 0);
    o.end().await;
}
