//! The page of the organization needs more than the organization: with any of that unreadable it still says whether
//! limits hold, what cannot be read and why, and the limits still go off. The pages are damaged in the file.

use axum::http::StatusCode;
use rusqlite::ffi::{SQLITE_BUSY, SQLITE_CORRUPT, SQLITE_IOERR};
use serde_json::{Value, json};

use super::effective::Applied;
use super::routes::{current, edit};
use super::unreadable::{repair_switch, switch_off, without_members};
use super::unreadable_tests::{PAGE, enforced, with_bad_page};
use super::{needs, store};
use crate::orchestrator::exit_confirm::test_state_in;
use crate::server::Shared;

const LONG: &str = "INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai-compatible', 'http://127.0.0.1:9', '', 1);
    INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, system_prompt, created_at) VALUES ('mine', 'mine', 'M', 'p', 'm', printf('%.*c', 40000, 'Q'), 1);
    INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s', 't', '/w', 'claude', 1, 1)";

/// Breaks the pages that carry on a long text of `Q`, and no page of a table.
fn break_long_text(dir: &std::path::Path, conn: rusqlite::Connection) {
    let size: usize = conn.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    drop(conn);
    let file = dir.join("history.db");
    let mut bytes = std::fs::read(&file).unwrap();
    let mut broken = 0;
    for page in bytes.chunks_mut(size).filter(|page| page[4..64].iter().all(|b| *b == b'Q')) {
        page[..4].fill(0xff);
        broken += 1;
    }
    assert!(broken > 1);
    std::fs::write(&file, bytes).unwrap();
}

/// A kernel on a file where `what` is damaged and the limits are on.
fn damaged(what: &str) -> (crate::util::TestDir, Shared) {
    let (dir, conn) = enforced("org-needs");
    conn.execute_batch(LONG).unwrap();
    if what == "prompt" {
        break_long_text(&dir, conn);
    } else {
        drop(with_bad_page(&dir, conn, what, PAGE, 0xff));
    }
    let state = test_state_in(&dir, crate::pty::PtyManager::new);
    (dir, state)
}

async fn body(error: crate::error::ApiError) -> (StatusCode, Value) {
    let answer = axum::response::IntoResponse::into_response(error);
    let status = answer.status();
    (status, serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap()).unwrap())
}

async fn page(state: &Shared) -> Value {
    let (status, body) = body(current(state, true).await.unwrap_err()).await;
    assert_eq!((status, &body["code"]), (StatusCode::CONFLICT, &json!("ORG_NEEDS_UNREADABLE")), "{body}");
    body
}

#[tokio::test]
async fn whatever_the_page_needs_is_damaged_it_says_how_the_limits_are_and_they_go_off() {
    for (what, name, nobody) in [
        ("prompt", "自建成员的资料（名字、提示词这些）", false),
        ("custom_agents", "自建成员的名单", true),
        ("providers", "接入商的设置", false),
        ("sessions", "对话列表", false),
        ("app_settings", "程序的设置", false),
    ] {
        let (_dir, state) = damaged(what);
        let told = page(&state).await;
        let why = format!("{name}读不出来（数据库文件里存它的地方坏了，错误码 SQLITE_CORRUPT）");
        let error = told["error"].as_str().unwrap();
        assert!(error.starts_with("组织架构本身读得出来") && error.contains(&why), "{what}: {error}");
        assert_eq!(error.contains("对谁都不放行"), nobody, "{what}: {error}");
        assert_eq!(
            (&told["limits"], &told["readable"]["positions"], told.get("switchedOff")),
            (&json!("on"), &json!(true), None),
            "{what}"
        );
        // Nothing more is let through than before: whom the limits hold is asked elsewhere, and is refused as it was.
        let held = state.db.call(|conn| Ok(Applied::now(conn).map(|now| now.in_force()).ok())).await.unwrap();
        assert_eq!(held, if nobody { None } else { Some(true) }, "{what}");

        // Neither plain way switches them off, and both name what is in the way and the button that helps.
        let mut draft = state.db.call(|conn| Ok(store::load(conn).map(|org| (org.revision, org.draft))?)).await.unwrap();
        draft.1.enforced = false;
        let mut request = serde_json::to_value(&draft.1).unwrap();
        request["revision"] = json!(draft.0);
        let saved = edit(&state, request.to_string().as_bytes(), true).await.unwrap_err();
        for refused in [saved, state.db.call(switch_off).await.unwrap_err()] {
            assert_eq!((refused.status, refused.code), (StatusCode::CONFLICT, Some("ORG_SWITCH_NOT_REACHED")), "{what}");
            let told = &refused.message;
            assert!(
                told.starts_with("限制没有关掉，仍在生效：") && told.contains("单独关掉限制…") && !told.contains("刷新"),
                "{what}: {told}"
            );
            assert!(told.contains(if nobody { "自建成员的名单读不出来" } else { why.as_str() }), "{what}: {told}");
        }
        assert_eq!(page(&state).await["limits"], json!("on"), "{what}: a refusal changes nothing");

        // Asked for alone the switch goes off, and the page that still cannot be made says so, with the note.
        state.db.call(repair_switch).await.unwrap();
        let told = page(&state).await;
        assert_eq!((&told["limits"], &told["switchedOff"]["repaired"]), (&json!("off"), &json!(true)), "{what}");
        assert!(told.get("readable").is_none() && !told["error"].as_str().unwrap().contains("对谁都不放行"), "{what}");
        // Off already, the save that is to leave them off is told as before.
        assert_eq!(edit(&state, request.to_string().as_bytes(), true).await.unwrap_err().code, Some("INTERNAL_ERROR"), "{what}");
    }
}

// The organization is damaged too: it comes first, and the other is told with it. A switch that cannot be read is on.
#[tokio::test]
async fn both_damaged_are_both_told_and_the_switch_that_cannot_be_read_is_on() {
    let (_dir, state) = damaged("custom_agents");
    for (damage, limits) in
        [("UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'", true), ("DELETE FROM org_settings", false)]
    {
        state.db.call(move |conn| Ok(conn.execute_batch(damage)?)).await.unwrap();
        let (_, told) = body(current(&state, true).await.unwrap_err()).await;
        let error = told["error"].as_str().unwrap();
        assert_eq!((&told["code"], &told["limits"], &told["readable"]["switch"]), (&json!("ORG_UNREADABLE"), &json!("on"), &json!(limits)));
        assert!(error.contains("职位“员工”的权限读不懂") && error.contains("另外，自建成员的名单读不出来（"), "{error}");
    }
}

// What reads by itself but did not come is not said to be damaged, and the limits are told all the same.
#[tokio::test]
async fn without_a_fault_to_name_the_limits_are_still_told() {
    let (_dir, conn) = enforced("org-needs-none");
    assert_eq!(needs::unread(&conn), None);
    let error = super::unreadable::without_needs(&conn, true, crate::error::ApiError::internal("x"));
    assert!(error.message.contains("这一次没有取到") && !error.message.contains("坏"), "{}", error.message);
    assert_eq!(body(error).await.1["limits"], json!("on"));
}

// A list that is only busy is not called damaged; one that is, is.
#[test]
fn a_busy_list_of_members_is_not_told_as_damaged() {
    let of = |code| without_members(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)).code;
    assert_eq!((of(SQLITE_BUSY), of(SQLITE_CORRUPT)), (Some("ORG_NOT_READ"), Some("ORG_SWITCH_NOT_REACHED")));
    let why = |code| needs::reason(&rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None));
    assert_eq!(why(SQLITE_BUSY), ("数据库正忙，过一会儿再试", "SQLITE_BUSY"));
    assert_eq!(why(SQLITE_IOERR), ("磁盘没能读出来", "SQLITE_IOERR"));
}
