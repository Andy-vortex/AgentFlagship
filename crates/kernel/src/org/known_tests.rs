//! A member is limited however its id is spelled in the organization: a write stores the member's own id and
//! says so, and what was stored otherwise is read as that member's.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::effective::{Applied, Company, of_run, stamp};
use super::known::{recognize, row, same};
use super::model::Member;
use super::routes::{bring_in, current, edit, preview};
use super::{duty_block, store, transfer};
use crate::orchestrator::exit_confirm::test_state;
use crate::server::Shared;
use crate::util::TestDir;

/// An office whose members are `claude`, `codex` and `qwen`.
fn office(label: &str) -> (TestDir, Shared) {
    let (dir, state) = test_state(label);
    let member =
        |id: &str| json!({ "id": id, "name": id, "displayName": id, "installed": true, "executablePath": format!("/fixture/{id}") });
    *state.cli_store.write().unwrap() = ["claude", "codex", "qwen"].map(member).to_vec();
    (dir, state)
}

fn seat(id: &str, position: Option<&str>, to: Option<&str>) -> Value {
    json!({ "agentId": id, "positionId": position, "departmentId": null, "reportsTo": to, "personalDuty": "", "limits": {} })
}

fn rows(members: Value) -> Vec<Member> {
    serde_json::from_value(members).unwrap()
}

async fn sql(state: &Shared, sql: &'static str) {
    state.db.call(move |conn| Ok(conn.execute_batch(sql)?)).await.unwrap();
}

/// The stored organization as a request with `members`.
async fn request(state: &Shared, members: Value) -> Value {
    let org = state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap();
    let mut body = serde_json::to_value(&org.draft).unwrap();
    body["revision"] = json!(org.revision);
    body["members"] = members;
    body
}

async fn put(state: &Shared, body: &Value) -> (StatusCode, Value, Option<Value>) {
    edit(state, body.to_string().as_bytes(), true).await.unwrap()
}

async fn stored_ids(state: &Shared) -> Vec<String> {
    let org = state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap();
    org.draft.members.into_iter().map(|m| m.agent_id).collect()
}

/// Whether `id` may lead now, with the limits on.
async fn leads(state: &Shared, id: &'static str) -> bool {
    sql(state, "UPDATE org_settings SET enforced = 1").await;
    let may = state.db.call(move |conn| Ok(Applied::now(conn)?.may_supervise(id).is_ok())).await.unwrap();
    sql(state, "UPDATE org_settings SET enforced = 0").await;
    may
}

fn codes(org: &Value) -> Vec<&str> {
    org["diagnostics"].as_array().unwrap().iter().filter_map(|d| d["code"].as_str()).collect()
}

#[tokio::test]
async fn a_write_is_stored_under_the_members_own_id_and_says_so() {
    for spelled in ["Qwen", "QWEN", " qwen "] {
        let (_dir, state) = office("org-known-write");
        let body = request(&state, json!([seat("codex", None, Some(spelled)), seat(spelled, Some("pos.staff"), Some("~user"))])).await;
        let (status, org, event) = put(&state, &body).await;
        assert_eq!(status, StatusCode::OK, "{org}");
        assert_eq!(org["renamedMembers"], json!([{ "from": spelled, "to": "qwen" }]), "once, however often it was written");
        assert_eq!((&org["members"][1]["agentId"], &org["members"][1]["known"]), (&json!("qwen"), &json!(true)));
        assert_eq!(org["members"][0]["reportsTo"], "qwen");
        assert_eq!(stored_ids(&state).await, ["codex", "qwen"]);
        // Everybody else gets the organization; what the request had written is for its sender.
        let mut sent = org.clone();
        sent.as_object_mut().unwrap().remove("renamedMembers");
        assert_eq!(event.unwrap()["org"], sent);
        assert!(!leads(&state, "qwen").await && leads(&state, "codex").await, "{spelled}");
    }
}

#[tokio::test]
async fn only_a_member_there_is_gets_another_id_and_nobody_gets_two_rows() {
    let (_dir, state) = office("org-known-others");
    let body = request(&state, json!([seat("qwen", Some("pos.staff"), None), seat("Nobody", Some("pos.staff"), Some("~user"))])).await;
    let (status, org, _) = put(&state, &body).await;
    assert_eq!((status, org.get("renamedMembers")), (StatusCode::OK, None), "{org}");
    assert_eq!(stored_ids(&state).await, ["Nobody", "qwen"]);
    assert!(codes(&org).contains(&"UNKNOWN_MEMBER"));

    let twice = request(&state, json!([seat("Qwen", Some("pos.staff"), None), seat("qwen", None, None)])).await;
    let (status, refused, _) = put(&state, &twice).await;
    assert_eq!((status, &refused["path"]), (StatusCode::BAD_REQUEST, &json!("members[1].agentId")), "{refused}");
    let blank = request(&state, json!([seat(" nobody ", None, None)])).await;
    assert_eq!(put(&state, &blank).await.0, StatusCode::BAD_REQUEST, "it is no id of anybody");

    // Two members whose ids differ only in case: neither is taken for the other.
    let mut like = rows(json!([seat("FOO", None, None), seat("Foo", None, None)]));
    assert_eq!(recognize(&mut like, &["foo", "Foo"]), []);
    assert!(same("Foo ", "foo") && !same("foo", "f oo"));
}

// The switch goes on for a stored `Qwen` too: the page has it as `qwen`, and that is no other change.
#[tokio::test]
async fn what_was_stored_under_another_spelling_limits_the_member_and_is_shown_as_its_own() {
    for spelled in ["Qwen", "QWEN", " qwen "] {
        let (_dir, state) = office("org-known-old");
        let insert = format!(
            "INSERT INTO org_members (agent_id, position_id, reports_to, personal_duty, limits_json, created_at, updated_at)
             VALUES ('{spelled}', 'pos.staff', 'Claude', '守住接口', '{{}}', 11, 12)"
        );
        state.db.call(move |conn| Ok(conn.execute_batch(&insert)?)).await.unwrap();
        assert!(!leads(&state, "qwen").await && !leads(&state, "Qwen").await && leads(&state, "claude").await, "{spelled}");

        let shown = current(&state, true).await.unwrap();
        let row = &shown["members"][0];
        assert_eq!(
            (&row["agentId"], &row["reportsTo"], &row["known"], &row["createdAt"]),
            (&json!("qwen"), &json!("claude"), &json!(true), &json!(11))
        );
        assert!(!codes(&shown).contains(&"UNKNOWN_MEMBER"), "{shown}");
        assert_eq!(stored_ids(&state).await, [spelled], "looking writes nothing");

        let mut on = request(&state, json!([seat("qwen", Some("pos.staff"), Some("claude"))])).await;
        on["members"][0]["personalDuty"] = json!("守住接口");
        on["enforced"] = json!(true);
        on["acknowledge"] = json!(super::diagnose::SEVERITY.map(|(code, _)| code));
        let (status, org, _) = put(&state, &on).await;
        assert_eq!((status, &org["enforced"]), (StatusCode::OK, &json!(true)), "{org}");
        assert_eq!(stored_ids(&state).await, ["qwen"]);
    }
}

// Whichever row limits the member is the one that counts, for the check, the page and the prompt alike.
#[tokio::test]
async fn of_two_old_rows_the_one_that_limits_counts() {
    let empty_own = json!([seat("Qwen", Some("pos.staff"), None), seat("qwen", None, None)]);
    let both = json!([seat("Qwen", Some("pos.gm"), None), seat("qwen", Some("pos.staff"), None)]);
    for (members, spelled) in [(empty_own, "Qwen"), (both, "qwen")] {
        let (_dir, state) = office("org-known-two");
        let rows = rows(members);
        assert_eq!(row(&rows, "qwen").unwrap().agent_id, spelled);
        let insert = rows.clone();
        let write = move |conn: &mut rusqlite::Connection| {
            for m in &insert {
                let sql =
                    "INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES (?1, ?2, '{}', 1, 1)";
                conn.execute(sql, rusqlite::params![m.agent_id, m.position_id])?;
            }
            Ok(())
        };
        state.db.call(write).await.unwrap();
        assert!(!leads(&state, "qwen").await);
        let shown = current(&state, true).await.unwrap();
        let members = shown["members"].as_array().unwrap();
        assert_eq!((members.len(), &members[0]["agentId"], &members[0]["positionId"]), (1, &json!("qwen"), &json!("pos.staff")));
        sql(&state, "UPDATE org_settings SET enforced = 1").await;
        let told = state.db.call(|conn| Ok(duty_block::block(conn, "qwen"))).await.unwrap();
        assert!(told.contains("职位：员工。"), "{told}");
    }
}

#[tokio::test]
async fn a_file_is_brought_in_under_the_members_own_ids() {
    let (_dir, state) = office("org-known-import");
    let draft = state.db.call(|conn| Ok(store::load(conn)?.draft)).await.unwrap();
    let mut file = transfer::export(&draft, true);
    file["members"] = json!([seat("QWEN", Some("pos.staff"), Some("Claude"))]);
    let renamed = json!([{ "from": "QWEN", "to": "qwen" }, { "from": "Claude", "to": "claude" }]);
    let (status, check) = preview(&state, json!({ "file": file.to_string() }).to_string().as_bytes()).await.unwrap();
    assert_eq!((status, &check["renamedMembers"]), (StatusCode::OK, &renamed), "{check}");
    assert_eq!(check["changes"][0]["id"], "qwen", "{check}");
    assert!(!codes(&check).contains(&"UNKNOWN_MEMBER"));
    let import = json!({ "file": file.to_string(), "revision": check["revision"] }).to_string();
    let (status, org, _) = bring_in(&state, import.as_bytes(), true).await.unwrap();
    assert_eq!((status, &org["renamedMembers"]), (StatusCode::OK, &renamed), "{org}");
    assert_eq!(stored_ids(&state).await, ["qwen"]);
    assert!(!leads(&state, "qwen").await);
    // The same file again changes nothing, and still says what it meant.
    let again = json!({ "file": file.to_string(), "revision": org["revision"] }).to_string();
    let (_, same, event) = bring_in(&state, again.as_bytes(), true).await.unwrap();
    assert_eq!((&same["revision"], &same["renamedMembers"], event), (&org["revision"], &renamed, None));
}

// The record of a run that began before is asked the same way, and so is the line of superiors (G1).
#[test]
fn an_old_record_and_the_line_of_superiors_know_the_member_too() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::run_migrations(&conn, crate::db::MIGRATIONS).unwrap();
    let mut draft = store::load(&conn).unwrap().draft;
    (draft.enforced, draft.rules.subtree_dispatch) = (true, true);
    draft.members = rows(json!([seat("Qwen", Some("pos.staff"), Some("CODEX")), seat("Codex", None, Some("Claude"))]));
    let mut run = serde_json::Map::new();
    stamp(&mut run, Company::of(&draft).as_ref());
    let org = Applied::between(of_run(&Value::Object(run)).unwrap(), Company::of(&draft));
    assert!(org.may_supervise("qwen").is_err());
    assert!(org.may_plan_for("claude", "qwen") && org.may_plan_for("codex", "qwen") && !org.may_plan_for("qwen", "codex"));
}
