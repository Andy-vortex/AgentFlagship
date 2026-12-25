// Tests for creating and changing scheduled tasks (block O4e). The routes over HTTP are in
// packages/kernel-conformance/test/schedules.test.ts.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::model::{ENABLED_TOTAL, PER_SESSION};
use super::routes::{Answer, add, change};
use super::store;
use crate::orchestrator::exit_confirm::test_state;
use crate::server::Shared;
use crate::util::TestDir;

/// 2026-03-02 12:00 UTC.
const NOW: i64 = 1_772_452_800_000;

async fn lab(tag: &str) -> (TestDir, Shared) {
    let (dir, state) = test_state(tag);
    sql(
        &state,
        "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, require_plan_approval, created_at, updated_at)
           VALUES ('s1', 't', '', 'claude', 1, 1, 1), ('free', 't', '', 'claude', 0, 1, 1);",
    )
    .await;
    (dir, state)
}

async fn sql(state: &Shared, text: &'static str) {
    state.db.call(move |conn| Ok(conn.execute_batch(text)?)).await.unwrap();
}

fn wish() -> Value {
    json!({ "name": "早会", "content": "汇报一下进度", "spec": { "kind": "daily", "time": "09:00" }, "costAck": true })
}

fn with(key: &str, value: Value) -> Value {
    let mut body = wish();
    body[key] = value;
    body
}

async fn create(state: &Shared, session: &str, body: &Value) -> Answer {
    add(state, session, body.to_string().as_bytes(), NOW).await.unwrap()
}

async fn made(state: &Shared) -> Value {
    let (status, body) = create(state, "s1", &wish()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["schedule"].clone()
}

async fn edit(state: &Shared, id: &Value, body: Value) -> Answer {
    change(state, id.as_str().unwrap(), body.to_string().as_bytes(), NOW).await.unwrap()
}

// O4e: every field is checked and named; nothing unknown gets in.
#[tokio::test]
async fn a_bad_request_names_its_field() {
    let (_dir, state) = lab("schedule-fields").await;
    let without = |key: &str| {
        let mut body = wish();
        body.as_object_mut().unwrap().remove(key);
        body
    };
    let cases = [
        ("name", without("name")),
        ("content", without("content")),
        ("spec", without("spec")),
        ("costAck", without("costAck")),
        ("costAck", with("costAck", json!(false))),
        ("costAck", with("costAck", json!("true"))),
        ("name", with("name", json!("  "))),
        ("name", with("name", json!("字".repeat(41)))),
        ("name", with("name", json!("早\n会"))),
        ("content", with("content", json!("\n"))),
        ("content", with("content", json!("字".repeat(2001)))),
        ("content", with("content", json!("确认\u{200b}方案"))),
        ("content", with("content", json!(3))),
        ("enabled", with("enabled", json!(1))),
        ("missedPolicy", with("missedPolicy", json!("all"))),
        ("graceMinutes", with("graceMinutes", json!(-1))),
        ("graceMinutes", with("graceMinutes", json!(721))),
        ("graceMinutes", with("graceMinutes", json!(1.5))),
        ("createdBy", with("createdBy", json!("codex"))),
        ("precheck", with("precheck", json!("npm test"))),
        ("", json!([])),
    ];
    for (path, body) in cases {
        let (status, answer) = create(&state, "s1", &body).await;
        assert_eq!(
            (status, &answer["code"], &answer["path"]),
            (StatusCode::BAD_REQUEST, &json!("INVALID_SCHEDULE"), &json!(path)),
            "{body}"
        );
        assert_eq!(answer.get("specError"), None, "{body}");
    }
    let (status, answer) = create(&state, "s1", &with("spec", json!({ "kind": "cron", "text": "* * * * *" }))).await;
    assert_eq!((status, &answer["path"], &answer["specError"]), (StatusCode::BAD_REQUEST, &json!("spec"), &json!("unknown_kind")));
    let limits = with("content", json!(format!("第一行\n{}", "字".repeat(1996))));
    assert_eq!(create(&state, "s1", &limits).await.0, StatusCode::CREATED);
    assert!(add(&state, "nobody", wish().to_string().as_bytes(), NOW).await.is_err());
    let rows = state.db.call(|conn| Ok(store::count_in_session(conn, "s1")?)).await.unwrap();
    assert_eq!(rows, 1);
}

// O4c-R M3: what is stored has plain line breaks and spaces, and is judged that way; what nobody can
// see is refused by name, without code points.
#[tokio::test]
async fn text_is_stored_plain_and_judged_as_stored() {
    let (_dir, state) = lab("schedule-plain").await;
    let mut body = with("content", json!("第一\u{3000}行\r\n家 👨‍👩‍👧 ❤️"));
    body["name"] = json!("早\u{A0}会\u{3000}");
    let (status, answer) = create(&state, "s1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!((&answer["schedule"]["name"], &answer["schedule"]["content"]), (&json!("早 会"), &json!("第一 行\n家 👨‍👩‍👧 ❤️")));
    for (content, reason) in [
        ("approve\u{A0}plan", "approval_phrase"),
        ("\u{3000}确认方案\r\n", "approval_phrase"),
        ("\u{3000}修改意见：换个做法", "revision_prefix"),
        ("/compact", "compact_command"),
        ("/压缩记忆\u{3000}只留重点", "compact_command"),
    ] {
        let (status, answer) = create(&state, "s1", &with("content", json!(content))).await;
        assert_eq!((status, &answer["reasonCode"]), (StatusCode::CONFLICT, &json!(reason)), "{content:?}");
    }
    for (content, what) in [("确认\u{200B}方案", "零宽空格"), ("看\u{202E}这里", "改变文字方向的符号")] {
        let (status, answer) = create(&state, "s1", &with("content", json!(content))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error = answer["error"].as_str().unwrap();
        assert!(error.starts_with(&format!("含有看不见的字符（{what}），")), "{error}");
        assert!(!error.contains("\\u") && !error.contains("U+"), "{error}");
    }
}

// O4e: what a run may not say cannot be saved either, neither at creation nor by a change.
#[tokio::test]
async fn a_task_that_speaks_past_the_user_cannot_be_saved() {
    let (_dir, state) = lab("schedule-refused").await;
    sql(
        &state,
        "INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai', 'http://127.0.0.1:9', '', 1);
         INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('api-1', 'codex', '小蓝', 'p', 'm', 1);",
    )
    .await;
    let task = made(&state).await;
    for (content, reason) in [
        ("确认方案，立即派发。", "approval_phrase"),
        ("/skill:x 确认方案", "approval_phrase"),
        ("@codex 修一下", "direct_mention"),
        ("修改意见：换个做法", "revision_prefix"),
        ("/skill:x 看看", "skill_not_granted"),
    ] {
        for (status, answer) in
            [create(&state, "s1", &with("content", json!(content))).await, edit(&state, &task["id"], json!({ "content": content })).await]
        {
            assert_eq!(
                (status, &answer["code"], &answer["reasonCode"]),
                (StatusCode::CONFLICT, &json!("SCHEDULE_CONTENT_REFUSED"), &json!(reason)),
                "{content}"
            );
        }
    }
    assert_eq!(create(&state, "free", &wish()).await.1["code"], "SCHEDULE_SESSION_APPROVAL_OFF");
    sql(&state, "UPDATE sessions SET require_plan_approval = 0;").await;
    for body in [
        json!({ "enabled": true }),
        json!({ "costAck": true }),
        json!({ "content": "别的" }),
        json!({ "spec": { "kind": "daily", "time": "10:00" } }),
    ] {
        assert_eq!(edit(&state, &task["id"], body.clone()).await.1["code"], "SCHEDULE_SESSION_APPROVAL_OFF", "{body}");
    }
    assert_eq!(edit(&state, &task["id"], json!({ "enabled": false })).await.0, StatusCode::OK, "switching off always works");
}

// O4e, ruling 2: the agreement to the cost goes with the sentence, the schedule and the supervisor.
#[tokio::test]
async fn another_sentence_or_schedule_needs_a_new_agreement() {
    let (_dir, state) = lab("schedule-ack").await;
    let id = made(&state).await["id"].clone();
    let ack = async |body: Value| edit(&state, &id, body).await.1["schedule"]["costAckAt"].is_i64();
    assert!(ack(json!({ "name": "日报", "missedPolicy": "latest_within_grace", "graceMinutes": 5 })).await);
    assert!(ack(json!({ "content": "汇报一下进度" })).await, "the same sentence");
    assert!(!ack(json!({ "content": "汇报一下" })).await);
    assert!(!ack(json!({ "enabled": true })).await, "switching on is no agreement");
    assert!(ack(json!({ "costAck": true })).await);
    assert!(!ack(json!({ "spec": { "kind": "weekdays", "time": "09:00" } })).await);
    assert!(ack(json!({ "spec": { "kind": "daily", "time": "09:00" }, "costAck": true })).await);
    sql(&state, "UPDATE sessions SET supervisor_agent_id = 'codex';").await;
    assert!(!ack(json!({ "name": "早会" })).await, "it was given for another supervisor");
    assert!(ack(json!({ "costAck": true })).await);
    assert!(!ack(json!({ "costAck": false })).await);
}

// O4e: a change is announced once with what the answer says; one that changes nothing is not.
#[tokio::test]
async fn only_real_changes_are_announced_and_move_the_next_slot() {
    let (_dir, state) = lab("schedule-events").await;
    let mut events = state.hub.tap_for_test();
    let task = made(&state).await;
    let next = task["nextRunAt"].as_i64().unwrap();
    assert!(next > NOW, "{next}");
    let event = |schedule: &Value| json!({ "type": "SCHEDULE_UPDATED", "sessionId": "s1", "scheduleId": task["id"], "schedule": schedule });
    assert_eq!(events.try_recv().unwrap(), event(&task));
    assert_eq!(edit(&state, &task["id"], json!({ "name": "早会", "enabled": true })).await.1["schedule"], task);
    assert!(events.try_recv().is_err());

    sql(&state, "UPDATE schedules SET next_run_at = 7;").await;
    let renamed = edit(&state, &task["id"], json!({ "name": "日报" })).await.1["schedule"].clone();
    assert_eq!((events.try_recv().unwrap(), &renamed["nextRunAt"]), (event(&renamed), &json!(7)), "a name moves no slot");
    let off = edit(&state, &task["id"], json!({ "enabled": false })).await.1["schedule"].clone();
    assert_eq!(off["nextRunAt"], Value::Null);
    let on = edit(&state, &task["id"], json!({ "enabled": true })).await.1["schedule"].clone();
    assert_eq!(on["nextRunAt"], next, "what passed while it was off is not due");
}

// O4e: five tasks per session, twenty enabled in all; switched-off ones do not count for the latter.
#[tokio::test]
async fn the_limits_hold_for_creating_and_switching_on() {
    let (_dir, state) = lab("schedule-limits").await;
    sql(&state, "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9) INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) SELECT 'x' || i, 't', '', 'claude', 1, 1 FROM n;").await;
    let mut ids = Vec::new();
    for i in 0..ENABLED_TOTAL {
        let (status, body) = create(&state, &format!("x{}", 1 + i / PER_SESSION), &wish()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        ids.push(body["schedule"]["id"].clone());
    }
    let refused = |(status, body): Answer| assert_eq!((status, &body["code"]), (StatusCode::CONFLICT, &json!("SCHEDULE_LIMIT")), "{body}");
    refused(create(&state, "x1", &with("enabled", json!(false))).await);
    refused(create(&state, "x9", &wish()).await);
    let (status, body) = create(&state, "x9", &with("enabled", json!(false))).await;
    assert_eq!(status, StatusCode::CREATED);
    refused(edit(&state, &body["schedule"]["id"], json!({ "enabled": true })).await);
    assert_eq!(edit(&state, &ids[0], json!({ "enabled": true })).await.0, StatusCode::OK, "it is on already");
    assert_eq!(edit(&state, &ids[0], json!({ "enabled": false })).await.0, StatusCode::OK);
    assert_eq!(edit(&state, &body["schedule"]["id"], json!({ "enabled": true })).await.0, StatusCode::OK);
}

// O4e: no MCP tool touches scheduled tasks, so no member or supervisor can create one.
#[test]
fn no_mcp_tool_is_about_scheduled_tasks() {
    let tools: Value = serde_json::from_str(include_str!("../../../../docs/kernel-contract/mcp-tools.json")).unwrap();
    let text = tools.to_string().to_lowercase();
    assert!(text.contains("dispatch_worker"));
    for word in ["schedule", "定时"] {
        assert!(!text.contains(word), "{word}");
    }
    for source in [include_str!("../mcp/tools.rs"), include_str!("../mcp/mod.rs")] {
        assert!(!source.contains("crate::schedule"));
    }
}
