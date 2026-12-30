//! A member is limited however its id is spelled in the organization: a write stores the member's own id and
//! says so, and what was stored otherwise is read as that member's.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::effective::{Applied, Company, of_run, stamp};
use super::known::{recognize, row, same, settled, stored_id};
use super::model::Member;
use super::routes::{bring_in, current, edit, export_file, preview};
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
        on["acknowledge"] = json!(
            shown["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["severity"] == "error")
                .map(|d| json!({ "code": d["code"], "digest": d["digest"] }))
                .collect::<Vec<_>>()
        );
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
        assert_eq!(row(&rows, "qwen", &[""; 0]).unwrap().agent_id, spelled);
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

/// The user's own API member with this id.
async fn add(state: &Shared, id: &'static str) {
    sql(
        state,
        "INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai', 'http://127.0.0.1:9', '', 1)",
    )
    .await;
    let sql = "INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES (?1, 'another', 'Another', 'p', 'm', 1)";
    state.db.call(move |conn| Ok(conn.execute(sql, [id])?)).await.unwrap();
}

/// The finding with this code.
fn finding<'a>(org: &'a Value, code: &str) -> &'a Value {
    org["diagnostics"].as_array().unwrap().iter().find(|d| d["code"] == code).unwrap_or(&Value::Null)
}

async fn applied(state: &Shared) -> Applied {
    state.db.call(|conn| Applied::now(conn)).await.unwrap()
}

// Two members there really are, `qwen` and the user's own `Qwen`: what is arranged for one never lands on the
// other, neither is let through while limits hold, and the page says which of them to change.
#[tokio::test]
async fn two_members_whose_ids_differ_in_case_are_never_taken_for_one() {
    let (_dir, state) = office("org-known-twins");
    add(&state, "Qwen").await;
    let mut body = request(&state, json!([seat("Qwen", Some("pos.staff"), None), seat("codex", None, Some("Qwen"))])).await;
    body["rules"]["subtreeDispatch"] = json!(true);
    let (status, org, _) = put(&state, &body).await;
    assert_eq!((status, org.get("renamedMembers")), (StatusCode::OK, None), "{org}");
    assert_eq!(stored_ids(&state).await, ["Qwen", "codex"]);
    assert_eq!((&org["members"][0]["agentId"], &org["members"][1]["reportsTo"]), (&json!("Qwen"), &json!("Qwen")));
    let clash = finding(&org, "MEMBER_ID_CLASH");
    assert_eq!((&clash["severity"], &clash["agentIds"]), (&json!("error"), &json!(["qwen", "Qwen"])), "{org}");
    let told = clash["message"].as_str().unwrap();
    assert!(told.contains("“qwen”和“Qwen”是不同的成员，请改“Qwen”"), "{told}");
    // A row for a third spelling is nobody's, and is not handed to either.
    let third = request(&state, json!([seat("QWEN", Some("pos.staff"), None)])).await;
    let (_, org, _) = put(&state, &third).await;
    assert!(codes(&org).contains(&"UNKNOWN_MEMBER") && stored_ids(&state).await == ["QWEN"], "{org}");
    let mut body = request(&state, body["members"].clone()).await;
    body["members"][0]["personalDuty"] = json!("守住接口");
    assert_eq!(put(&state, &body).await.0, StatusCode::OK);

    sql(&state, "UPDATE org_settings SET enforced = 1").await;
    let now = applied(&state).await;
    for id in ["qwen", "Qwen", "QWEN"] {
        let refusal = now.may_supervise(id).unwrap_err().message(id);
        assert!(refusal.contains("编号和另一位成员一样，或者只差大小写"), "{refusal}");
        assert!(!now.may_plan_for("claude", id) && !now.may_plan_for(id, "codex") && now.may_review(id, &["codex"]).is_err());
    }
    assert!(now.may_supervise("codex").is_ok() && now.may_supervise("claude").is_ok(), "nobody else is held up");
    // G2 cannot tell their rank either, and a run that began so stays so.
    let mut run = serde_json::Map::new();
    stamp(&mut run, now.company());
    let began = Applied::between(
        of_run(&Value::Object(run)).unwrap(),
        Company::of(&{
            let mut draft = state.db.call(|conn| Ok(store::load(conn)?.draft)).await.unwrap();
            draft.members.clear();
            draft
        }),
    );
    assert!(began.may_supervise("qwen").is_err() && began.may_supervise("codex").is_ok());
    let (own, other) = state.db.call(|conn| Ok((duty_block::block(conn, "Qwen"), duty_block::block(conn, "qwen")))).await.unwrap();
    assert!(own.contains("职位：员工。") && own.contains("守住接口") && other.is_empty(), "{own} / {other}");
    let pays = state.db.call(|conn| Ok((stored_id(conn, "Qwen")?, stored_id(conn, "qwen")?))).await.unwrap();
    assert_eq!(pays, (Some("Qwen".into()), None));

    // The user's own one is gone: then there is one member again, and the rest is as for every old row.
    sql(&state, "DELETE FROM custom_agents").await;
    let now = applied(&state).await;
    assert!(now.may_supervise("qwen").unwrap_err().message("q").contains("职位“员工”"));
    let shown = current(&state, true).await.unwrap();
    assert_eq!((finding(&shown, "MEMBER_ID_CLASH"), &shown["members"][1]["agentId"]), (&Value::Null, &json!("qwen")));
}

// An API member may even be given the very id of a tool. Nobody can tell those two apart at all.
#[tokio::test]
async fn two_members_with_one_id_are_told_too() {
    let (_dir, state) = office("org-known-one-id");
    add(&state, "qwen").await;
    let shown = current(&state, true).await.unwrap();
    assert_eq!(finding(&shown, "MEMBER_ID_CLASH")["agentIds"], json!(["qwen", "qwen"]));
    assert!(!leads(&state, "qwen").await && leads(&state, "codex").await);
}

#[test]
fn a_row_is_not_moved_from_one_real_member_to_the_other() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::run_migrations(&conn, crate::db::MIGRATIONS).unwrap();
    let mut draft = store::load(&conn).unwrap().draft;
    draft.members = rows(json!([seat("Qwen", Some("pos.staff"), None), seat("qwen", None, None)]));
    assert_eq!(settled(&draft, &["qwen", "Qwen"]).members, draft.members);
    let one = settled(&draft, &["qwen"]).members;
    assert_eq!((one.len(), one[0].agent_id.as_str(), one[0].position_id.as_deref()), (1, "qwen", Some("pos.staff")));
}

// Old rows are told on the page: which one counts, what becomes of the other, and what it does to the salary.
// Looking changes nothing, and a file made of them can be brought in again.
#[tokio::test]
async fn old_rows_are_told_until_a_save_puts_them_right() {
    let insert = "INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES";
    let pay = "UPDATE org_positions SET pay_multiplier_pct = 300 WHERE id = 'pos.staff';
               UPDATE org_positions SET pay_multiplier_pct = 150 WHERE id = 'pos.gm';";
    let both = "认的是“qwen”那一行（职位“员工”）：先认有限制的，都有限制就认写法和他的编号一样的。另外的“Qwen”（职位“总经理”）现在不算数，也没有删；";
    let cases = [
        (
            "('Qwen', 'pos.staff', '{}', 1, 1)",
            vec!["写成“Qwen”（职位“员工”），现在按他本人算", "以前按 100% 发，从这一版起按 300% 发；已经发过的不改"],
        ),
        ("('Qwen', NULL, '{\"maxTasksPerRun\":2}', 1, 1)", vec!["写成“Qwen”（没有职位）"]),
        ("('Qwen', 'pos.gm', '{}', 1, 1), ('qwen', 'pos.staff', '{}', 1, 1)", vec!["有 2 行", both]),
        (
            "('Qwen', 'pos.staff', '{}', 1, 1), ('qwen', NULL, '{}', 1, 1)",
            vec!["认的是“Qwen”那一行（职位“员工”）", "另外的“qwen”（没有职位）", "以前按 100% 发，从这一版起按 300% 发"],
        ),
    ];
    for (stored, words) in cases {
        let (_dir, state) = office("org-known-told");
        let write = format!("{pay} {insert} {stored};");
        state.db.call(move |conn| Ok(conn.execute_batch(&write)?)).await.unwrap();
        let before = stored_ids(&state).await;
        let shown = current(&state, true).await.unwrap();
        let told = finding(&shown, "MEMBER_OLD_ROWS");
        let message = told["message"].as_str().unwrap();
        assert_eq!((&told["severity"], &told["agentIds"]), (&json!("warn"), &json!(["qwen"])));
        for word in &words {
            assert!(message.contains(word), "{message}\n{word}");
        }
        assert_eq!(message.contains("工资"), words.last().unwrap().contains("% 发"), "only where it changes: {message}");
        assert_eq!(stored_ids(&state).await, before, "looking changes nothing");

        let file = export_file(&state, true).await.unwrap();
        let (status, check) = preview(&state, json!({ "file": file.to_string() }).to_string().as_bytes()).await.unwrap();
        assert_eq!((status, &check["changes"], &check["pay"]), (StatusCode::OK, &json!([]), &json!([])), "{check}");

        let mut save = request(&state, shown["members"].clone()).await;
        let row = &shown["members"][0];
        save["members"] = json!([{ "agentId": "qwen", "positionId": row["positionId"], "departmentId": null, "reportsTo": null, "personalDuty": "x", "limits": row["limits"] }]);
        let (status, org, _) = put(&state, &save).await;
        assert_eq!((status, finding(&org, "MEMBER_OLD_ROWS")), (StatusCode::OK, &Value::Null), "{org}");
        assert_eq!(stored_ids(&state).await, ["qwen"]);
        assert_eq!(finding(&current(&state, true).await.unwrap(), "MEMBER_OLD_ROWS"), &Value::Null);
    }
}

// What the import compares with is what the page shows, at the check and when it is done.
#[tokio::test]
async fn an_import_compares_with_the_old_rows_as_the_page_shows_them() {
    let (_dir, state) = office("org-known-import-old");
    sql(
        &state,
        "UPDATE org_positions SET pay_multiplier_pct = 300 WHERE id = 'pos.staff';
         INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES ('Qwen', 'pos.staff', '{}', 1, 1)",
    )
    .await;
    let file = export_file(&state, true).await.unwrap();
    assert_eq!(file["members"][0]["agentId"], "qwen");
    let mut other = file.clone();
    other["members"][0]["positionId"] = json!("pos.gm");
    let (_, check) = preview(&state, json!({ "file": other.to_string() }).to_string().as_bytes()).await.unwrap();
    let pay = &check["pay"][0];
    assert_eq!(
        (&pay["change"], &pay["id"], &pay["before"], &pay["from"]["id"]),
        (&json!("changed"), &json!("qwen"), &json!(300), &json!("pos.staff")),
        "{check}"
    );
    // Not accepted: who had 300% keeps it, and the position with it.
    let import = json!({ "file": other.to_string(), "revision": check["revision"] }).to_string();
    let (status, org, _) = bring_in(&state, import.as_bytes(), true).await.unwrap();
    assert_eq!(
        (status, &org["members"][0]["agentId"], &org["members"][0]["positionId"]),
        (StatusCode::OK, &json!("qwen"), &json!("pos.staff")),
        "{org}"
    );
}

// Limits nobody can read are limits: the row that has them counts, for a salary too.
#[test]
fn a_row_whose_limits_cannot_be_read_restricts() {
    let conn = crate::util::test_conn("org-known-odd-limits");
    conn.execute_batch(
        "INSERT INTO org_members (agent_id, limits_json, created_at, updated_at) VALUES ('Qwen', '{\"maxTasksPerRun\":\"x\"}', 1, 1), ('qwen', '{}', 1, 1)",
    )
    .unwrap();
    assert_eq!(stored_id(&conn, "qwen").unwrap().as_deref(), Some("Qwen"));
    conn.execute("UPDATE org_members SET limits_json = '{}'", []).unwrap();
    assert_eq!(stored_id(&conn, "qwen").unwrap().as_deref(), Some("qwen"));
}

// While nobody can say who the members are, nobody can say that no two look alike.
#[test]
fn without_the_list_of_members_nobody_is_let_through() {
    let conn = crate::util::test_conn("org-known-no-list");
    conn.execute_batch("PRAGMA foreign_keys = OFF; UPDATE org_settings SET enforced = 1; ALTER TABLE custom_agents RENAME TO elsewhere")
        .unwrap();
    assert_eq!(Applied::now(&conn).map(drop).unwrap_err().code, Some("ORG_UNREADABLE"));
    conn.execute("UPDATE org_settings SET enforced = 0", []).unwrap();
    assert!(!Applied::now(&conn).unwrap().in_force(), "off is off");
}
