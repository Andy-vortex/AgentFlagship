//! SUPSWAP: a plan is there, and then another supervisor leads the conversation. No run begins with the plan of the one
//! before: its record would name them, its review would be given by the other, and a result that was paid for and
//! passed would end as blocked, in no list, with its folder gone.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::mention::test_hook;
use super::plan_gate_fixture_tests::{Office, plan};
use super::position_accept_tests::{Env, LIMIT, has};
use super::recovery_matrix_tests::git;
use super::stopping::Caller;
use super::{approve, complexity, intent, mention, plans, recovery, recovery_ops, shown, stages};
use crate::repo;

const BEFORE: &str = "opencode";
const NOW: &str = "claude";

fn task() -> Value {
    json!([{"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
        "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []}])
}

struct Case {
    e: Env,
    sid: String,
}

impl Case {
    /// `BEFORE` leads, and made the plan on the card `m1` unless the session asks for no approval.
    async fn new(asks: bool) -> Case {
        let e = Env::new().await;
        e.write_script(&[("a1", &["a1.txt"], 0), ("direct", &["a1.txt"], 0), ("task_1", &["a1.txt"], 0)], "PASS");
        let sid = e.f.session_id.clone();
        let case = Case { e, sid };
        case.change(
            "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
             VALUES ('u1', ?1, 'user', '用户', 'USER_TEXT', '写文件', '[]', 10)",
        )
        .await;
        case.change(&format!("UPDATE sessions SET require_plan_approval = {}, plan_status = 'IDLE' WHERE id = ?1", i64::from(asks))).await;
        case.led_by(BEFORE).await;
        if asks {
            let plan = json!({"planId": "p1", "status": "PENDING", "revisionCount": 0, "originMessageId": "u1", "originalGoal": "写文件",
                "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": task(), "graphVersion": 1,
                "thinkingLevel": "medium", "thinkingMode": "auto"});
            case.change(&format!(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m1', ?1, '{BEFORE}', 'OPENCODE', 'PLAN_APPROVAL_CARD', '方案', '[]', '{plan}', 11)"
            ))
            .await;
        }
        case
    }

    async fn change(&self, sql: &str) {
        let (sql, sid) = (sql.to_string(), self.sid.clone());
        self.e.state.db.call(move |conn| Ok(conn.execute(&sql, [&sid])?)).await.unwrap();
    }

    async fn led_by(&self, who: &str) {
        self.change(&format!("UPDATE sessions SET supervisor_agent_id = '{who}' WHERE id = ?1")).await;
    }

    /// Another one leads from the moment `key` is reached; the flag says that it was.
    fn led_from(&self, key: &str) -> Arc<AtomicBool> {
        let reached = Arc::new(AtomicBool::new(false));
        let (here, sid) = (reached.clone(), self.sid.clone());
        test_hook::arm(&format!("{key}:{}", self.sid), move |state| async move {
            let led =
                state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET supervisor_agent_id = ?1 WHERE id = ?2", [NOW, &sid])?));
            led.await.unwrap();
            here.store(true, Ordering::SeqCst);
        });
        reached
    }

    async fn approve(&self, plan: &str, message: &str, caller: Caller) -> Result<(), String> {
        let card = shown::plan_card(&self.e.state, &self.sid, plan, Some(message), &json!({})).await.unwrap();
        let req = json!({"planId": plan, "messageId": message, "revisionCount": 0, "shown": card["digest"]});
        approve::approve_as(&self.e.state, &self.sid, &req, caller).await.map_err(|r| r.message)
    }

    async fn propose(&self) -> Result<(), String> {
        plans::propose_by_for_test(&self.e.state, &self.sid, "u1", task().as_array().unwrap().clone(), BEFORE).await
    }

    async fn runs(&self) -> Vec<Value> {
        self.e.state.db.call(|conn| repo::list_managed_runs(conn, None)).await.unwrap()
    }

    async fn messages(&self) -> Vec<Value> {
        let sid = self.sid.clone();
        self.e.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    fn started(&self) -> usize {
        let text = std::fs::read_to_string(self.e.f.root.join("stub-calls.log")).unwrap_or_default();
        let calls = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
        calls.filter(|v| v["event"] == "argv" && v["role"] == "worker").count()
    }

    async fn ended(&self) -> Value {
        let began = Instant::now();
        loop {
            let run = self.runs().await.into_iter().next().unwrap_or_default();
            let live = self.e.state.orchestrator.registry().run(run["runId"].as_str().unwrap_or_default());
            let over = live.is_none_or(|(_, ctl)| ctl.feedback.load(Ordering::SeqCst));
            if over && !["PREPARING", "RUNNING", "REVIEWING"].contains(&run["phase"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(began.elapsed() < LIMIT, "did not end: {run}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// What the end of a run came to, as its user finds it.
    async fn came_to(&self) -> Value {
        let run = self.ended().await;
        let path = run["candidatePath"].as_str().unwrap_or_default();
        // The folder is put away after the end is told.
        let (live, _) = self.e.state.orchestrator.registry().run(run["runId"].as_str().unwrap()).unwrap();
        drop(live.lock().await);
        json!({"phase": run["phase"], "recorded": run["supervisorId"], "reviewer": run["quality"]["reviewer"], "passed": run["review"]["passed"],
            "listed": recovery::visible(&self.e.state, &run), "folder": Path::new(path).is_dir(),
            "branch": !git(&self.e.f.workspace, &["branch", "--list", run["candidateBranch"].as_str().unwrap_or("-")]).is_empty(),
            "members": self.started(), "summary": run["summary"]})
    }

    /// Nobody was started, no run is on record, and the plan is a card that waits. The card.
    async fn assert_waits(&self, what: &str) -> Value {
        if !self.runs().await.is_empty() {
            panic!("{what}: a run began with the plan of the supervisor before: {:#}", self.came_to().await);
        }
        assert_eq!((self.started(), self.e.state.orchestrator.registry().all().len()), (0, 0), "{what}");
        let cards: Vec<Value> = self.messages().await.into_iter().filter(|m| m["planPayload"].is_object()).collect();
        assert_eq!(cards.len(), 1, "{what}: {cards:#?}");
        let plan = &cards[0]["planPayload"];
        assert_eq!((&cards[0]["type"], &plan["status"], &plan["runId"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING"), &Value::Null));
        assert_eq!(cards[0]["senderId"], BEFORE, "{what}: given to somebody else");
        cards[0].clone()
    }
}

/// That another one leads now, as the refusals say it.
const WHO: &str = "这份方案是 OPENCODE 写的，现在的主控是 CLAUDE";

/// The plan begins by itself; who leads was changed while it was being made, or right before it is stored.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_begins_by_itself_does_not_begin_for_the_supervisor_before() {
    for late in [false, true] {
        let mut case = Case::new(false).await;
        let reached = if late { Some(case.led_from("plan_stored")) } else { None };
        if !late {
            case.led_by(NOW).await;
        }
        case.propose().await.unwrap();
        assert!(reached.is_none_or(|r| r.load(Ordering::SeqCst)));
        case.assert_waits(&format!("late={late}")).await;
        let all = case.messages().await;
        let told: Vec<&str> = all.iter().filter(|m| m["type"] == "SYSTEM_EVENT").filter_map(|m| m["content"].as_str()).collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains(WHO) && told[0].contains("提出修改意见") && !told[0].contains("等你批准"), "{told:?}");
        case.e.f.shutdown_current().await;
    }
}

/// The user approves the card of the supervisor before.
#[tokio::test(flavor = "multi_thread")]
async fn the_card_of_the_supervisor_before_cannot_be_approved() {
    for caller in [Caller::Sync, Caller::Background] {
        let mut case = Case::new(true).await;
        case.led_by(NOW).await;
        let refused = case.approve("p1", "m1", caller).await.expect_err("started");
        let card = case.assert_waits(&format!("{caller:?}")).await;
        assert!(refused.contains(WHO) && refused.contains("方案还在") && refused.contains("提出修改意见"), "{refused}");
        assert!(card["planPayload"].get("notBegun").is_none(), "{card}");
        case.e.f.shutdown_current().await;
    }
}

/// The record is there already when somebody else takes over, right before the run is registered: nobody is started, and
/// what asked for the run says what can be done.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_takes_over_before_the_run_is_registered_counts() {
    let mut case = Case::new(true).await;
    let reached = case.led_from("dispatch_registers");
    let refused = case.approve("p1", "m1", Caller::Sync).await.expect_err("started");
    assert!(reached.load(Ordering::SeqCst));
    assert!(refused.contains(WHO) && refused.contains("提出修改意见") && !refused.contains("重新批准"), "{refused}");
    let card = case.messages().await.into_iter().find(|m| m["id"] == "m1").unwrap();
    assert_eq!((&card["planPayload"]["status"], case.started()), (&json!("PENDING"), 0), "{card}");
    assert!(case.e.state.orchestrator.registry().all().is_empty());
    case.e.f.shutdown_current().await;

    let mut case = Case::new(false).await;
    let reached = case.led_from("dispatch_registers");
    let refused = case.propose().await.expect_err("started");
    assert!(reached.load(Ordering::SeqCst));
    assert!(refused.contains(WHO) && refused.contains("重新发一次") && !refused.contains("继续剩余任务"), "{refused}");
    let run = case.runs().await.remove(0);
    assert_eq!((&run["phase"], case.started()), (&json!("INTERRUPTED"), 0), "{run}");
    assert!(recovery::visible(&case.e.state, &run), "{run}");
    assert_eq!(case.e.preview(&run).await["actions"], json!(["end"]), "what is told can be done");
    case.e.f.shutdown_current().await;
}

/// "Go on" with a run of the supervisor before.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_of_the_supervisor_before_does_not_go_on() {
    let mut case = Case::new(true).await;
    case.e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
    case.approve("p1", "m1", Caller::Sync).await.unwrap();
    let run = case.ended().await;
    assert_eq!((&run["phase"], case.started()), (&json!("INTERRUPTED"), 1), "{run}");
    case.e.write_script(&[("a1", &["a1.txt"], 0)], "PASS");
    let click = async |key: &str| {
        let seen = case.e.preview(&run).await;
        let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": key,
            "shown": seen["shown"]});
        recovery_ops::confirm(&case.e.state, &case.sid, "run_p1", &go).await.map_err(|e| e.message)
    };
    // Somebody else takes over when the click was let through already.
    let reached = case.led_from("dispatch_registers");
    let refused = click("late").await.expect_err("went on");
    assert!(reached.load(Ordering::SeqCst));
    assert!(refused.contains(WHO) && refused.contains("换回"), "{refused}");
    let run = case.runs().await.remove(0);
    assert_eq!((&run["phase"], case.started()), (&json!("INTERRUPTED"), 1), "{run}");
    assert!(recovery::visible(&case.e.state, &run) && Path::new(run["candidatePath"].as_str().unwrap()).is_dir(), "{run}");
    // And when they led before it.
    let seen = case.e.preview(&run).await;
    assert_eq!(seen["actions"], json!(["end"]), "{seen}");
    // The way back that was told is one.
    case.led_by(BEFORE).await;
    assert!(has(&case.e.preview(&run).await, "resume"));
    case.e.f.shutdown_current().await;
}

/// All stages of a plan were written at once: the next one is a card of whoever wrote it, not of who leads by now.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_stays_with_who_wrote_it() {
    for changed in [false, true] {
        let mut case = Case::new(true).await;
        let stages = task().to_string();
        case.change(&format!(
            "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'APPROVED', '$.planningInfo',
             json('{{\"stage\":1,\"attempts\":[]}}'), '$.remainingStages', json('[{stages}]')) WHERE session_id = ?1 AND id = 'm1'"
        ))
        .await;
        if changed {
            case.led_by(NOW).await;
        }
        stages::offer_next(&case.e.state, &case.sid, "run_p1", "abc").await;
        stages::offer_next(&case.e.state, &case.sid, "run_plan_none", "abc").await;
        let all = case.messages().await;
        assert!(all.iter().all(|m| m["planPayload"]["previousPlanId"].is_null()), "only runs of a plan id with its prefix are offered one");
        case.change(
            "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.planId', 'plan_1') WHERE session_id = ?1 AND id = 'm1'",
        )
        .await;
        stages::offer_next(&case.e.state, &case.sid, "run_plan_1", "abc").await;
        let all = case.messages().await;
        let card = all.iter().find(|m| m["planPayload"]["previousPlanId"] == "plan_1").unwrap_or_else(|| panic!("{all:#?}"));
        assert_eq!((&card["senderId"], &card["planPayload"]["status"]), (&json!(BEFORE), &json!("PENDING")), "{changed}");
        let told = all.iter().filter(|m| m["type"] == "SYSTEM_EVENT" && m["content"].as_str().unwrap().contains(WHO)).count();
        assert_eq!(told, usize::from(changed));
        if changed {
            let (plan, id) = (card["planPayload"]["planId"].as_str().unwrap(), card["id"].as_str().unwrap());
            let refused = case.approve(plan, id, Caller::Sync).await.expect_err("started");
            assert!(refused.contains(WHO), "{refused}");
        }
        assert_eq!((case.runs().await.len(), case.started()), (0, 0));
        case.e.f.shutdown_current().await;
    }
}

/// What the user is told to do: who leads now plans anew, and that card is theirs.
#[tokio::test(flavor = "multi_thread")]
async fn who_leads_now_plans_anew_from_the_card() {
    for again in [false, true] {
        let o = Office::new("claude", vec![plan("codex")]).await;
        let old = o.card(json!({"proposedTasks": task()})).await;
        assert_eq!(old["senderId"], "claude");
        let sid = o.session.clone();
        let lead = async |who: &'static str| {
            let sid = sid.clone();
            let led =
                o.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET supervisor_agent_id = ?1 WHERE id = ?2", [who, &sid])?));
            led.await.unwrap();
        };
        lead("api_boss").await;
        if again {
            // And somebody else again, while that plan is being made.
            let sid = sid.clone();
            test_hook::arm(&format!("revised:{}", o.session), move |state| async move {
                let led = state
                    .db
                    .call(move |conn| Ok(conn.execute("UPDATE sessions SET supervisor_agent_id = 'gemini' WHERE id = ?1", [&sid])?));
                led.await.unwrap();
            });
        }
        assert_eq!(o.revise(&old).await, (200, json!({"ok": true})));
        let card = o.cards().await.pop().unwrap();
        assert_eq!((&card["senderId"], &card["planPayload"]["status"]), (&json!("api_boss"), &json!("PENDING")), "{card}");
        let told: Vec<String> = o.told().await.into_iter().filter(|text| text.contains("这份方案是")).collect();
        let plan_id = card["planPayload"]["planId"].as_str().unwrap();
        let seen = shown::plan_card(&o.state, &o.session, plan_id, None, &json!({})).await.unwrap()["digest"].clone();
        let req = json!({"planId": plan_id, "messageId": card["id"], "revisionCount": 1, "shown": seen});
        let refused =
            approve::approve_as(&o.state, &o.session, &req, Caller::Sync).await.expect_err("the folder is no Git project").message;
        if again {
            assert!(told.len() == 1 && told[0].contains("这份方案是 接口主控 写的，现在的主控是 小双"), "{told:?}");
            assert!(refused.contains("这份方案是 接口主控 写的"), "{refused}");
        } else {
            assert!(told.is_empty() && !refused.contains("这份方案是"), "{told:?} {refused}");
        }
        o.end().await;
    }
}

/// Without a plan there is none of somebody else: whoever led when the task was given is who it is recorded for and who
/// reviews it, also when another one takes over right then.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_without_a_plan_is_recorded_for_who_reviews_it() {
    for tool in [true, false] {
        let mut case = Case::new(false).await;
        let reached = case.led_from("dispatch_registers");
        if tool {
            let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写 a1.txt", "target_files": ["a1.txt"]});
            crate::mcp::tools::dispatch_worker(&case.e.state, &args, &case.sid).await.unwrap();
        } else {
            let sid = case.sid.clone();
            let session = case.e.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
            let directive = intent::Directive {
                clean_content: "写 a1.txt".into(),
                target_agent_id: Some("codex".into()),
                explicit_skill_name: None,
                disable_prerequisites: true,
                confirm_plan: false,
                plan_only: false,
                thinking_mode: "auto".into(),
            };
            let low = complexity::Assessment { mode: "auto".into(), level: complexity::Level::Low, reasons: vec![], score: 1 };
            mention::dispatch(&case.e.state, &session, &directive, &low, vec![], "u1").await.unwrap();
        }
        assert!(reached.load(Ordering::SeqCst));
        let run = case.ended().await;
        assert_eq!((&run["supervisorId"], case.started()), (&json!(BEFORE), 1), "tool={tool}: {run}");
        assert_eq!(run["quality"]["reviewer"], run["supervisorId"], "tool={tool}: {run}");
        case.e.f.shutdown_current().await;
    }
}

/// What the run asks again when it is registered, and what it cannot read then.
#[path = "supervisor_swap_unread_tests.rs"]
mod unread;
