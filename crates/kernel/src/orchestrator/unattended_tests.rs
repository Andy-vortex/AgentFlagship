use super::super::Overlay;
use super::super::approve::approve;
use super::super::chat;
use super::super::direct;
use super::super::late;
use super::super::memory;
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

/// Until no turn is under way any more.
async fn ends(office: &Office) {
    let ended = async {
        loop {
            let open: i64 = office
                .state
                .db
                .call(|c| Ok(c.query_row("SELECT coalesce(sum(planning_open), 0) FROM messages", [], |r| r.get(0))?))
                .await
                .unwrap();
            if open == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    // Hang guard only.
    tokio::time::timeout(std::time::Duration::from_secs(60), ended).await.expect("the started turn ends");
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
    // The whole list: one more or one less is a decision somebody has to take here. `--setting-sources user` keeps out
    // what the project's own files allow; `--no-session-persistence` leaves nothing another start could resume.
    // Planning and the memory: packages/kernel-conformance/test/schedule-read-only.test.ts.
    let exact = [
        "-p",
        "问",
        "--effort",
        "low",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "Read,Grep,Glob",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--disallowedTools",
        "mcp__*",
        "--permission-mode",
        "plan",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--setting-sources",
        "user",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ];
    assert_eq!(cli_args("claude", "问").unwrap(), exact);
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
    assert_eq!(
        plan["heldTurn"],
        json!({ "reason": NOT_READ_ONLY, "trigger": "scheduled", "supervisorId": "codex", "supervisorName": card["senderName"] })
    );
    let content = card["content"].as_str().unwrap();
    assert!(content.contains(LIGHT) && content.contains("没法保证") && content.contains("现在开始"), "{content}");
    assert_eq!(office.session().await["planStatus"], "AWAITING_TURN_START", "no plan waits");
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
    ends(&office).await;
    let cards = office.cards().await;
    assert_eq!(cards.len(), 2, "started once: {cards:?}");
    assert_eq!((&cards[0]["planPayload"]["status"], &cards[1]["planPayload"]["status"]), (&json!("APPROVED"), &json!("PENDING")));
    assert!(cards[1]["planPayload"].get("heldTurn").is_none());
    assert_eq!(office.session().await["planStatus"], "AWAITING_PLAN_APPROVAL", "now a plan does wait");
    let cancel = format!("/api/sessions/{}/plan/cancel", office.session);
    let late = office.ask("POST", &cancel, json!({ "planId": cards[0]["planPayload"]["planId"], "messageId": cards[0]["id"] })).await;
    assert_eq!((late.0, &late.1["error"]), (404, &json!("这句话已经开始了，不能再收起。")));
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
    assert!(store::is_held_turn(&office.cards().await[0]));
    office.end().await;
    let office = Office::new("codex", vec![]).await;
    office.say("刚才的任务完成了吗？").await.unwrap();
    assert!(office.cards().await.is_empty(), "answered as before");
    office.end().await;
}

// A yes is for the sentence on that card, that one time. Whatever falls due later asks again, the same sentence too,
// and so it is after a third (docs/kernel-contract/README.md, "Scheduled tasks").
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_is_for_one_sentence_one_time() {
    let office = Office::new("codex", vec![]).await;
    for round in 1..=3 {
        let said = falls_due(&office, LIGHT).await;
        let cards = office.cards().await;
        let card = cards.last().unwrap();
        assert!(store::is_held_turn(card) && card["planPayload"]["status"] == "PENDING", "round {round}: {card}");
        assert_eq!(card["planPayload"]["originMessageId"], json!(said), "round {round}: its own card");
        assert_eq!(cards.iter().filter(|c| store::is_held_turn(c)).count(), round);
        approve(&office.state, &office.session, &yes(card)).await.unwrap();
        ends(&office).await;
    }
    office.end().await;
}

// Nor does the click reach the plan that comes of the sentence, not even with plan approval switched off meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_with_plan_approval_off_still_leaves_the_plan_to_the_user() {
    let office = Office::new("codex", vec![]).await;
    falls_due(&office, LIGHT).await;
    let card = office.cards().await[0].clone();
    let sid = office.session.clone();
    office.state.db.call(move |c| Ok(c.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?", [sid])?)).await.unwrap();
    approve(&office.state, &office.session, &yes(&card)).await.unwrap();
    ends(&office).await;
    assert_eq!(office.cards().await.last().unwrap()["planPayload"]["status"], "PENDING");
    assert!(waits(&office).await && office.state.orchestrator.registry().all().is_empty());
    office.end().await;
}

// No plan waits, so nothing says that one does: not the state, not the answer about the state, not what the model reads.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_calls_the_sentence_a_plan() {
    let office = Office::new("codex", vec![]).await;
    falls_due(&office, LIGHT).await;
    let supervisor = || async {
        let agents = office.state.agents(Some("codex".into())).await.unwrap();
        find_agent(&agents, "codex").unwrap()["status"].clone()
    };
    assert_eq!((&office.session().await["planStatus"], supervisor().await), (&json!("AWAITING_TURN_START"), json!("AWAITING_TURN_START")));
    let said = |messages: &[Value]| {
        let card = messages.iter().rfind(|m| store::is_held_turn(m)).unwrap();
        [memory::status_report(&[], messages), memory::task_ledger(&[], messages, 5), memory::rolling_summary(None, &[card], 4000)]
    };
    let [report, ledger, summary] = said(&office.messages().await);
    assert!(report.contains("1 句定时的话等你开始") && report.contains(LIGHT) && !report.contains("方案"), "{report}");
    assert!(ledger.contains("还没开始") && ledger.contains("等用户点") && !ledger.contains("同意"), "nobody said yes: {ledger}");
    assert!(ledger.contains("没有方案") && ledger.contains(LIGHT) && !ledger.contains("确认方案"), "{ledger}");
    assert!(summary.contains("还没开始，等用户点") && !summary.contains("方案"), "{summary}");

    // Begun, it is told so, and it is too late to put it away.
    let mut begun = office.messages().await;
    begun.iter_mut().rfind(|m| store::is_held_turn(m)).unwrap()["planPayload"]["status"] = json!("APPROVED");
    assert!(said(&begun)[2].contains("用户点了开始"));

    // Beside a plan both are told, and the plan comes first; with the plan gone the sentence waits on.
    let sid = office.session.clone();
    let plan = json!({ "planId": "p", "status": "PENDING", "revisionCount": 0, "planMarkdown": "", "proposedTasks": [{ "title": "写", "agentName": "甲" }] });
    let added = plan.clone();
    let id = office.state.db.call(move |conn| {
        let card = store::add_message(conn, &sid, ("codex", "小码"), "PLAN_APPROVAL_CARD", "")?;
        let id = card["id"].as_str().unwrap().to_string();
        store::update_message(conn, &id, MessagePatch { plan_payload: Some(added), ..MessagePatch::default() })?;
        store::set_status(conn, &sid, store::session_waits_for(conn, &sid)?.unwrap(), None)?;
        Ok(id)
    });
    let id = id.await.unwrap();
    assert_eq!(office.session().await["planStatus"], "AWAITING_PLAN_APPROVAL");
    let [report, ..] = said(&office.messages().await);
    assert!(report.contains("1 项待确认方案，1 句定时的话等你开始"), "{report}");
    let cancel = format!("/api/sessions/{}/plan/cancel", office.session);
    let put_away = |plan: Value, id: Value| office.ask("POST", &cancel, json!({ "planId": plan, "messageId": id }));
    // A plan is what the supervisor waited with until now.
    let plan_waits = Overlay { status: store::AWAITING_PLAN, progress: 25, title: None };
    office.state.orchestrator.set_overlay("codex", Some(plan_waits));
    assert_eq!(put_away(json!("p"), json!(id)).await.0, 200);
    assert_eq!(office.messages().await.last().unwrap()["content"], "执行方案已取消。");
    assert_eq!((&office.session().await["planStatus"], supervisor().await), (&json!("AWAITING_TURN_START"), json!("AWAITING_TURN_START")));

    let held = office.cards().await[0].clone();
    assert_eq!(put_away(held["planPayload"]["planId"].clone(), held["id"].clone()).await.0, 200);
    let messages = office.messages().await;
    assert_eq!(messages.last().unwrap()["content"], "这句定时的话没有开始，你收起了它。");
    assert!(said(&messages)[2].contains("用户收起了，没有开始"));
    assert_eq!((&office.session().await["planStatus"], supervisor().await), (&json!("IDLE"), json!("IDLE")));
    assert!(approve(&office.state, &office.session, &yes(&held)).await.is_err(), "put away, it does not start");
    office.end().await;
}

/// How a member is said to stand, in every conversation.
async fn stands_as(office: &Office, id: &str) -> Value {
    find_agent(&office.state.agents(None).await.unwrap(), id).unwrap()["status"].clone()
}

/// Another conversation of the same office with a sentence that fell due and waits for `codex`: its id and the card.
async fn waits_elsewhere(office: &Office) -> (String, Value) {
    let lead = json!({ "title": "别处", "supervisorAgentId": "codex", "workspacePath": office.session().await["workspacePath"] });
    let (code, made) = office.ask("POST", "/api/sessions", lead).await;
    assert_eq!(code, 201, "{made}");
    let id = made["session"]["session"]["id"].as_str().unwrap().to_string();
    let sid = id.clone();
    let said = office.state.db.call(move |conn| store::add_message(conn, &sid, ("user", "定时任务·别处"), "USER_TEXT", LIGHT));
    let said = said.await.unwrap()["id"].as_str().unwrap().to_string();
    hold(&office.state, &id, ("codex", "小码"), LIGHT, &said).await.unwrap();
    let sid = id.clone();
    let messages = office.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    (id, messages.last().unwrap().clone())
}

// The member says that a sentence waits exactly as long as a card with his name does, whoever leads the conversation by
// then and however the card goes. A member who does something else is not taken from it.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_waits_as_long_as_a_card_names_him() {
    for how in ["put away", "started", "the conversation is deleted"] {
        for another_leads in [false, true] {
            let what = format!("{how}, another leads: {another_leads}");
            let office = Office::new("codex", vec![]).await;
            falls_due(&office, LIGHT).await;
            let card = office.cards().await[0].clone();
            let (other, other_card) = waits_elsewhere(&office).await;
            let session = format!("/api/sessions/{}", office.session);
            if another_leads {
                assert_eq!(office.ask("PATCH", &session, json!({ "supervisorAgentId": "claude" })).await.0, 200, "{what}");
                assert_eq!(stands_as(&office, "claude").await, "IDLE", "{what}: nothing waits for the new one");
            }
            // A new name is only a name.
            assert_eq!(office.ask("PATCH", "/api/world/members/codex", json!({ "displayName": "小林" })).await.0, 200, "{what}");
            assert_eq!(stands_as(&office, "codex").await, "AWAITING_TURN_START", "{what}");
            let gone = async |session: &str, card: &Value| match how {
                "put away" => {
                    let which = json!({ "planId": card["planPayload"]["planId"], "messageId": card["id"] });
                    assert_eq!(office.ask("POST", &format!("/api/sessions/{session}/plan/cancel"), which).await.0, 200, "{what}");
                }
                "started" => approve(&office.state, session, &yes(card)).await.unwrap(),
                _ => assert_eq!(office.ask("DELETE", &format!("/api/sessions/{session}"), Value::Null).await.0, 200, "{what}"),
            };
            if how == "started" {
                // Begun, it is his turn or that of whoever leads now, and he does something else for a moment.
                assert_eq!(office.ask("DELETE", &format!("/api/sessions/{other}"), Value::Null).await.0, 200, "{what}");
            } else {
                gone(&other, &other_card).await;
            }
            assert_eq!(stands_as(&office, "codex").await, "AWAITING_TURN_START", "{what}: the first card still names him");
            gone(&office.session, &card).await;
            ends(&office).await;
            if how != "started" || another_leads {
                assert_eq!(stands_as(&office, "codex").await, "IDLE", "{what}");
            }
            assert_ne!(stands_as(&office, "codex").await, "AWAITING_TURN_START", "{what}");
            assert_ne!(stands_as(&office, "claude").await, "AWAITING_TURN_START", "{what}");
            office.end().await;
        }
    }

    let office = Office::new("codex", vec![]).await;
    let runs = Overlay { status: "RUNNING", progress: 40, title: None };
    office.state.orchestrator.set_overlay("codex", Some(runs));
    let (other, _) = waits_elsewhere(&office).await;
    assert_eq!(stands_as(&office, "codex").await, "RUNNING", "at work");
    assert_eq!(office.ask("DELETE", &format!("/api/sessions/{other}"), Value::Null).await.0, 200);
    assert_eq!(stands_as(&office, "codex").await, "RUNNING", "still at work");
    office.end().await;
}

// 立即运行 is the user's own click: the card does not say that a time came.
#[tokio::test(flavor = "multi_thread")]
async fn the_card_says_who_began_it() {
    let office = Office::new("codex", vec![]).await;
    for (trigger, says, not) in [
        (crate::schedule::model::Trigger::Manual, "你点了“立即运行”", "到点了"),
        (crate::schedule::model::Trigger::Scheduled, "到点了", "立即运行"),
    ] {
        let sid = office.session.clone();
        let said = office.state.db.call(move |conn| {
            let said = store::add_message(conn, &sid, ("user", "定时任务·早会"), "USER_TEXT", LIGHT)?;
            let id = said["id"].as_str().unwrap().to_string();
            conn.execute(
                "INSERT OR IGNORE INTO schedules (id, session_id, name, content, spec_json, enabled, missed_policy, grace_minutes, next_run_at, created_at, updated_at)
                 VALUES ('sch_1', ?, '早会', '你好', '{\"kind\":\"daily\",\"time\":\"09:00\"}', 1, 'skip', 0, 1, 1, 1)",
                [&sid],
            )?;
            let posted = crate::schedule::store::Outcome::Posted { message_id: id.clone() };
            crate::schedule::store::record(conn, "sch_1", trigger, 1, &posted, 1)?;
            Ok(id)
        });
        let said = said.await.unwrap();
        hold(&office.state, &office.session, ("codex", "小码"), LIGHT, &said).await.unwrap();
        let card = office.cards().await.last().unwrap().clone();
        assert_eq!(card["planPayload"]["heldTurn"]["trigger"], trigger.code());
        let content = card["content"].as_str().unwrap();
        assert!(content.starts_with(says) && !content.contains(not), "{content}");
    }
    office.end().await;
}

// An answer that comes late, beside a sentence that waits: the state goes back to the sentence, and nothing starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_leaves_the_sentence_waiting() {
    let office = Office::new("codex", vec![]).await;
    falls_due(&office, LIGHT).await;
    let sid = office.session.clone();
    let id = office.state.db.call(move |conn| {
        let answer = store::add_message(conn, &sid, ("codex", "小码"), "EXECUTION_FEEDBACK", "")?;
        store::set_status(conn, &sid, "PLANNING", None)?;
        Ok(str_of(&answer, "id"))
    });
    let record = late::Record::Answer { message_id: id.await.unwrap(), content: "迟到的回答".into(), at: crate::util::now_ms() };
    office.state.db.call(move |conn| late::put(conn, &record).map(|_| ())).await.unwrap();
    assert_eq!(office.session().await["planStatus"], "AWAITING_TURN_START");
    assert_eq!(office.cards().await[0]["planPayload"]["status"], "PENDING");
    assert!(office.state.orchestrator.registry().all().is_empty());
    office.end().await;
}

/// A card in another conversation that nobody can read: whoever asks which cards still wait gets an error.
async fn a_card_nobody_can_read(office: &Office) {
    let (other, card) = waits_elsewhere(office).await;
    let id = str_of(&card, "id");
    let spoil = office.state.db.call(move |c| Ok(c.execute("UPDATE messages SET plan_payload_json = '{' WHERE id = ?", [id])?));
    assert_eq!(spoil.await.unwrap(), 1);
    assert!(office.state.db.call(|c| Ok(named(c, None)?)).await.is_err(), "{other}");
}

/// The status of `codex` in the last list of members the page was sent since the last call; `None` without one.
fn told_of_codex(events: &[Value]) -> Option<Value> {
    let last = events.iter().rfind(|e| e["type"] == "AGENTS_UPDATED")?;
    Some(find_agent(last["agents"].as_array().unwrap(), "codex").unwrap()["status"].clone())
}

// Once it is stored that the sentence has begun, it begins: who else still waits is only told, and a failure there
// stops nothing. The card has no second click.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_that_is_stored_as_begun_begins() {
    let mut office = Office::new("codex", vec![]).await;
    let said = falls_due(&office, LIGHT).await;
    let card = office.cards().await[0].clone();
    a_card_nobody_can_read(&office).await;
    office.events();
    approve(&office.state, &office.session, &yes(&card)).await.unwrap();
    approve(&office.state, &office.session, &yes(&card)).await.unwrap();
    ends(&office).await;
    let cards = office.cards().await;
    assert_eq!(cards.len(), 2, "started, and once: {cards:?}");
    assert_eq!((&cards[0]["planPayload"]["status"], &cards[1]["planPayload"]["originMessageId"]), (&json!("APPROVED"), &json!(said)));
    let events = office.events();
    let shown = events.iter().find(|e| e["type"] == "MESSAGE_UPDATED" && e["message"]["id"] == card["id"]);
    assert_eq!(shown.unwrap()["message"]["planPayload"]["status"], "APPROVED");
    let states: Vec<&Value> = events.iter().filter(|e| e["type"] == "SESSION_UPDATED").map(|e| &e["session"]["planStatus"]).collect();
    assert_eq!(states.last(), Some(&&json!("AWAITING_PLAN_APPROVAL")), "{states:?}");
    assert_eq!(told_of_codex(&events), Some(json!("AWAITING_PLAN_APPROVAL")));
    office.end().await;
}

// The page is told what became of the card, the conversation and the member, also where the cards cannot be read.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_is_told_that_nobody_waits_any_more() {
    for unreadable in [false, true] {
        for how in ["put away", "deleted"] {
            let what = format!("{how}, unreadable: {unreadable}");
            let mut office = Office::new("codex", vec![]).await;
            falls_due(&office, LIGHT).await;
            let card = office.cards().await[0].clone();
            assert_eq!(stands_as(&office, "codex").await, "AWAITING_TURN_START", "{what}");
            if unreadable {
                a_card_nobody_can_read(&office).await;
            }
            office.events();
            let session = format!("/api/sessions/{}", office.session);
            if how == "deleted" {
                let files = office.state.data_dir.join("uploads").join(&office.session);
                std::fs::create_dir_all(&files).unwrap();
                assert_eq!(office.ask("DELETE", &session, Value::Null).await.0, 200, "{what}");
                let gone = async {
                    while files.exists() {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                };
                // Hang guard only.
                tokio::time::timeout(std::time::Duration::from_secs(60), gone).await.expect("its files go with it");
            } else {
                let which = json!({ "planId": card["planPayload"]["planId"], "messageId": card["id"] });
                assert_eq!(office.ask("POST", &format!("{session}/plan/cancel"), which).await.0, 200, "{what}");
            }
            let events = office.events();
            assert_eq!(told_of_codex(&events), Some(json!("IDLE")), "{what}");
            if how == "put away" {
                let state = events.iter().rfind(|e| e["type"] == "SESSION_UPDATED").map(|e| &e["session"]["planStatus"]);
                assert_eq!(state, Some(&json!("IDLE")), "{what}");
            }
            office.end().await;
        }
    }
}

// The app ends after the click: the conversation says that the sentence was cut off, once, unless its answer is there.
#[tokio::test(flavor = "multi_thread")]
async fn a_begun_sentence_that_was_cut_off_is_told() {
    // What the last kernel left: nothing yet, a session that plans with half an answer, a whole answer.
    for (left, answer, state, tells, after) in [
        ("nothing", None, "IDLE", true, "IDLE"),
        ("half an answer", Some("在的，今"), "PLANNING", true, "IDLE"),
        ("an answer that is stored, not yet noted", Some("在的。"), "COMPLETED", false, "COMPLETED"),
    ] {
        let office = Office::new("codex", vec![]).await;
        let said = falls_due(&office, LIGHT).await;
        let (sid, id) = (office.session.clone(), str_of(&office.cards().await[0], "id"));
        let cut = office.state.db.call(move |conn| {
            conn.execute(
                "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'APPROVED') WHERE id = ?",
                [&id],
            )?;
            scheduled_turn::open(conn, &said)?;
            if let Some(answer) = answer {
                store::add_message(conn, &sid, ("codex", "小码"), "EXECUTION_FEEDBACK", answer)?;
            }
            store::set_status(conn, &sid, state, None)?;
            // No run is left to say it, and a second start has nothing more to tell.
            Ok((settle_cut_off(conn)?, settle_cut_off(conn)?))
        });
        assert_eq!(cut.await.unwrap(), (0, 0), "{left}");
        let messages = office.messages().await;
        let told: Vec<&str> = messages.iter().filter(|m| m["type"] == "SYSTEM_EVENT").map(|m| m["content"].as_str().unwrap()).collect();
        assert_eq!(told.len(), usize::from(tells), "{left}: {told:?}");
        assert!(told.iter().all(|t| t.contains("没有做完") && t.contains(&format!("> {LIGHT}")) && t.contains("重新发一次")), "{told:?}");
        assert_eq!(office.session().await["planStatus"], after, "{left}");
        assert_eq!(office.cards().await[0]["planPayload"]["status"], "APPROVED", "{left}");
        office.end().await;
    }
}
