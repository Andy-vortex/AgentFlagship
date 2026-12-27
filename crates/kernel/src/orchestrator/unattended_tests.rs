use super::super::approve::approve;
use super::super::chat;
use super::super::direct;
use super::super::plan_gate_fixture_tests::Office;
use super::super::scheduled_turn::{settle_cut_off, waits_for_user};
use super::*;

const LIGHT: &str = "你好，今天怎么样";

/// A scheduled task says `content`, and the turn of it runs to its end.
async fn falls_due(office: &Office, content: &str) -> String {
    let (sid, text) = (office.session.clone(), content.to_string());
    let message = office
        .state
        .db
        .call(move |conn| {
            let message = store::add_message(conn, &sid, ("user", "定时任务·早会"), "USER_TEXT", &text)?;
            let source = scheduled_turn::source("sch_1", "早会").to_string();
            conn.execute("UPDATE messages SET source_json = ? WHERE id = ?", [source.as_str(), message["id"].as_str().unwrap()])?;
            Ok(message["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();
    let request = UserRequest { content: content.into(), scheduled: true, ..UserRequest::default() };
    chat::orchestrate(&office.state, &office.session, request, Vec::new(), &message).await.unwrap();
    message
}

async fn waits(office: &Office) -> bool {
    let sid = office.session.clone();
    office.state.db.call(move |conn| waits_for_user(conn, &sid)).await.unwrap()
}

fn yes(card: &Value) -> Value {
    json!({ "planId": card["planPayload"]["planId"], "messageId": card["id"], "revisionCount": 0 })
}

// Every CLI the kernel has arguments for an answer for is either held by arguments or not called.
#[test]
fn only_what_the_program_enforces_counts_as_reading() {
    let known = ["claude", "codex", "gemini", "qwen", "grok", "opencode", "antigravity", "cursor", "codebuddy", "kimi", "copilot"];
    for id in known {
        assert!(direct::cli_args(id, "问", "/x", None).is_some(), "{id}");
        assert_eq!(cli_args(id, "问").is_some(), READ_ONLY_CLIS.contains(&id), "{id}");
        let agent = |over: Value| {
            let mut a = json!({ "id": id, "kind": "cli", "installed": true, "executablePath": "/x" });
            a.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
            vec![a]
        };
        assert_eq!(must_wait(&agent(json!({})), id), !READ_ONLY_CLIS.contains(&id), "{id}");
        for never_called in [json!({ "installed": false }), json!({ "executablePath": "" }), json!({ "kind": "api" })] {
            assert!(!must_wait(&agent(never_called.clone()), id), "{id} {never_called}");
        }
    }
    let args = cli_args("claude", "问").unwrap();
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("{flag}")) + 1].as_str();
    assert_eq!(after("--tools"), "Read,Grep,Glob");
    assert_eq!((after("--mcp-config"), after("--disallowedTools")), (r#"{"mcpServers":{}}"#, "mcp__*"));
    assert_eq!((after("--permission-mode"), after("--settings")), ("plan", r#"{"disableAllHooks":true}"#));
    for alone in ["--strict-mcp-config", "--disable-slash-commands"] {
        assert!(args.iter().any(|a| a == alone), "{alone}");
    }
    assert_eq!(args.iter().filter(|a| *a == "--mcp-config").count(), 1);
}

#[test]
fn the_page_knows_the_same_programs() {
    let source = include_str!("../../../../packages/shared/src/schedule.ts");
    let list = READ_ONLY_CLIS.map(|id| format!("'{id}'")).join(", ");
    assert!(source.contains(&format!("SCHEDULE_READ_ONLY_CLIS: readonly string[] = [{list}];")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_due_sentence_waits_on_a_card_until_the_user_clicks_that_card() {
    let office = Office::new("codex", vec![]).await;
    let said = falls_due(&office, LIGHT).await;
    let cards = office.cards().await;
    let [card] = &cards[..] else { panic!("{cards:?}") };
    let plan = &card["planPayload"];
    assert_eq!((&plan["status"], &plan["originMessageId"], &plan["originalGoal"]), (&json!("PENDING"), &json!(said), &json!(LIGHT)));
    assert_eq!(plan["heldTurn"], json!({ "reason": NOT_READ_ONLY, "supervisorId": "codex", "supervisorName": card["senderName"] }));
    let content = card["content"].as_str().unwrap();
    assert!(content.contains(LIGHT) && content.contains("没法保证") && content.contains("现在开始"), "{content}");
    assert_eq!(office.session().await["planStatus"], "AWAITING_PLAN_APPROVAL");
    assert_eq!(office.messages().await.len(), 2, "no answer was begun");
    assert!(waits(&office).await);
    // It is busy for the next due task (`schedule::gate`).
    let sid = office.session.clone();
    let busy = office.state.db.call(move |conn| {
        let session = repo::require_session(conn, &sid)?;
        crate::schedule::gate::busy(conn, &session, crate::util::now_ms())
    });
    assert_eq!(busy.await.unwrap(), Some(crate::schedule::model::Reason::BusyPendingPlan));

    // No yes that does not name the card, no typed one, no revision.
    for lacks in ["messageId", "revisionCount"] {
        let mut blind = yes(card);
        blind.as_object_mut().unwrap().remove(lacks);
        assert!(approve(&office.state, &office.session, &blind).await.is_err(), "{lacks}");
    }
    let typed = UserRequest { content: "确认方案".into(), ..UserRequest::default() };
    let told = chat::orchestrate(&office.state, &office.session, typed, Vec::new(), &said).await.unwrap_err();
    assert!(told.contains("现在开始"), "{told}");
    assert_eq!(office.revise(card).await.0, 404);
    assert_eq!(office.cards().await[0]["planPayload"]["status"], "PENDING");

    // The click. The CLI of the fixture does not exist, so the sentence goes on to a plan, which waits as well.
    approve(&office.state, &office.session, &yes(card)).await.unwrap();
    approve(&office.state, &office.session, &yes(card)).await.unwrap();
    let ended = async {
        loop {
            let open: i64 =
                office.state.db.call(|c| Ok(c.query_row("SELECT sum(planning_open) FROM messages", [], |r| r.get(0))?)).await.unwrap();
            if open == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    // Hang guard only.
    tokio::time::timeout(std::time::Duration::from_secs(60), ended).await.expect("the started turn ends");
    let cards = office.cards().await;
    assert_eq!(cards.len(), 2, "started once: {cards:?}");
    assert_eq!((&cards[0]["planPayload"]["status"], &cards[1]["planPayload"]["status"]), (&json!("APPROVED"), &json!("PENDING")));
    assert!(cards[1]["planPayload"].get("heldTurn").is_none());
    assert!(waits(&office).await, "the click let the sentence begin; it approved no plan");
    assert!(office.state.orchestrator.registry().all().is_empty());
    office.end().await;
}

// The click alone, without a plan after it, sends nobody to work; and a turn the end of the app cut off after it is told.
#[tokio::test(flavor = "multi_thread")]
async fn the_click_is_no_approval_of_a_plan_and_hides_no_turn_that_was_cut_off() {
    let office = Office::new("codex", vec![]).await;
    let said = falls_due(&office, LIGHT).await;
    office
        .state
        .db
        .call(move |conn| {
            conn.execute("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'APPROVED') WHERE plan_payload_json IS NOT NULL", [])?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(waits(&office).await);
    let count = |status: &'static str, said: String| {
        office.state.db.call(move |conn| {
            conn.execute("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', ?) WHERE plan_payload_json IS NOT NULL", [status])?;
            conn.execute_batch("DELETE FROM schedule_runs; DELETE FROM schedules;")?;
            conn.execute(
                "INSERT INTO schedules (id, session_id, name, content, spec_json, enabled, missed_policy, grace_minutes, next_run_at, created_at, updated_at)
                 SELECT 'sch_1', session_id, '早会', '你好', '{\"kind\":\"daily\",\"time\":\"09:00\"}', 1, 'skip', 0, 1, 1, 1 FROM messages WHERE id = ?",
                [&said],
            )?;
            let posted = crate::schedule::store::Outcome::Posted { message_id: said.clone() };
            crate::schedule::store::record(conn, "sch_1", crate::schedule::model::Trigger::Scheduled, 1, &posted, 1)?;
            scheduled_turn::open(conn, &said)?;
            settle_cut_off(conn)
        })
    };
    assert_eq!(count("APPROVED", said.clone()).await.unwrap(), 1, "it had started");
    assert_eq!(count("PENDING", said).await.unwrap(), 0, "its card waits, nothing was cut off");
    office.end().await;
}

// Unwatched, a program that cannot be held is not called even where the card is not in the way.
#[tokio::test(flavor = "multi_thread")]
async fn a_status_question_waits_too_and_the_users_own_does_not() {
    let office = Office::new("codex", vec![]).await;
    falls_due(&office, "刚才的任务完成了吗？").await;
    assert!(is_held(&office.cards().await[0]));
    office.end().await;
    let office = Office::new("codex", vec![]).await;
    office.say("刚才的任务完成了吗？").await.unwrap();
    assert!(office.cards().await.is_empty(), "answered as before");
    office.end().await;
}
