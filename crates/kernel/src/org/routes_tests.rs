use axum::http::StatusCode;
use serde_json::{Value, json};

use super::diagnose::{Agent, Supervised, diagnose, error_codes};
use super::effective::Applied;
use super::model::Draft;
use super::routes::{self, ENFORCEABLE, SwitchOffQuery, bring_in, current, edit, preview};
use super::store::{self, OrgError};
use super::unreadable::switch_off;
use crate::orchestrator::exit_confirm::test_state;
use crate::server::Shared;

fn agent(id: &str) -> Agent {
    Agent { id: id.into(), installed: true, workspace: true, can_run_review: true }
}

async fn stored(state: &Shared) -> store::Org {
    state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap()
}

/// The stored organization as a request, with `revision`.
async fn request(state: &Shared) -> Value {
    let org = stored(state).await;
    let mut body = serde_json::to_value(&org.draft).unwrap();
    body["revision"] = json!(org.revision);
    body
}

async fn put(state: &Shared, body: &Value, enforceable: bool) -> (StatusCode, Value, Option<Value>) {
    edit(state, body.to_string().as_bytes(), enforceable).await.unwrap()
}

fn draft(state: &Value) -> Draft {
    let mut value = state.clone();
    value.as_object_mut().unwrap().remove("revision");
    serde_json::from_value(value).unwrap()
}

fn ack_of(diagnostics: &[Value]) -> Value {
    json!(
        diagnostics
            .iter()
            .filter(|d| d["severity"] == "error")
            .map(|d| json!({ "code": d["code"], "digest": d["digest"] }))
            .collect::<Vec<_>>()
    )
}

fn member(id: &str, position: Option<&str>, to: Option<&str>) -> Value {
    json!({ "agentId": id, "positionId": position, "departmentId": null, "reportsTo": to, "personalDuty": "", "limits": {} })
}

// R2: a write answers with the whole organization, sends it once, and a write that changes nothing
// sends nothing.
#[tokio::test]
async fn a_write_answers_and_announces_the_whole_organization() {
    let (_dir, state) = test_state("org-write");
    let mut body = request(&state).await;
    body["members"] = json!([member("claude", Some("pos.gm"), Some("~user")), member("codex", None, Some("claude"))]);
    let (status, org, event) = put(&state, &body, ENFORCEABLE).await;
    assert_eq!((status, &org["revision"], &org["enforced"]), (StatusCode::OK, &json!(2), &json!(false)), "{org}");
    assert_eq!(event, Some(json!({ "type": "ORG_UPDATED", "org": org })));
    let claude = &org["members"][0];
    assert_eq!(
        (&claude["positionName"], &claude["rank"], &claude["badge"], &claude["known"]),
        (&json!("总经理"), &json!(2), &json!("purple"), &json!(false))
    );
    assert_eq!((&org["members"][1]["positionName"], &org["members"][1]["rank"]), (&Value::Null, &Value::Null));
    assert_eq!(org["positions"][0]["isPreset"], json!(true));
    // The badge's shape comes with the position and with the member who holds it.
    let shapes: Vec<&Value> = org["positions"].as_array().unwrap().iter().map(|p| &p["badgeShape"]).collect();
    assert_eq!(shapes, [&json!(0), &json!(1), &json!(2), &json!(3), &json!(4)]);
    assert_eq!((&claude["badgeShape"], &org["members"][1]["badgeShape"]), (&json!(1), &Value::Null));

    body["revision"] = json!(2);
    let (status, same, event) = put(&state, &body, ENFORCEABLE).await;
    assert_eq!((status, same["revision"].clone(), event), (StatusCode::OK, json!(2), None));

    body["revision"] = json!(1);
    let error = edit(&state, body.to_string().as_bytes(), ENFORCEABLE).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("REVISION_CONFLICT")));
}

// R2: a refusal is 400 INVALID_ORG with `path` next to `error` and `code`, also when a part has the
// wrong shape; it changes nothing.
#[tokio::test]
async fn a_refusal_names_the_field_at_the_top_level() {
    let (_dir, state) = test_state("org-refused");
    let good = request(&state).await;
    let before = stored(&state).await;
    type Change = fn(&mut Value);
    let cases: [(&str, Change); 14] = [
        ("revision", |b| b["revision"] = json!("1")),
        ("revision", |b| drop(b.as_object_mut().unwrap().remove("revision"))),
        ("enforced", |b| drop(b.as_object_mut().unwrap().remove("enforced"))),
        ("rules", |b| b["rules"]["extra"] = json!(true)),
        ("positions", |b| b["positions"] = json!({})),
        ("positions[1]", |b| b["positions"][1]["grants"]["canApprovePlans"] = json!(true)),
        ("positions[2].name", |b| b["positions"][2]["name"] = json!("")),
        ("positions[3].name", |b| b["positions"][3]["name"] = json!(" 总经理 ")),
        ("members[0]", |b| b["members"] = json!([{ "agentId": "claude" }])),
        ("members[0].positionId", |b| b["members"] = json!([member("claude", Some("pos_0000000000000000"), None)])),
        ("acknowledge", |b| b["acknowledge"] = json!(null)),
        ("acknowledge[1]", |b| b["acknowledge"] = json!(["SUBTREE_EMPTY", "ALL"])),
        ("", |b| b["approve"] = json!(true)),
        ("", |b| *b = json!([1])),
    ];
    for (path, change) in cases {
        let mut body = good.clone();
        change(&mut body);
        let (status, answer, event) = put(&state, &body, ENFORCEABLE).await;
        assert_eq!((status, &answer["code"], &answer["path"]), (StatusCode::BAD_REQUEST, &json!("INVALID_ORG"), &json!(path)), "{answer}");
        assert!(answer["error"].as_str().is_some_and(|text| !text.is_empty()) && event.is_none(), "{path}");
    }
    let (status, answer, _) = edit(&state, b"{", ENFORCEABLE).await.unwrap();
    assert_eq!((status, &answer["path"]), (StatusCode::BAD_REQUEST, &json!("")));
    assert_eq!(stored(&state).await, before);
}

// R2: while nothing applies positions, the switch stays off, whatever is acknowledged. The block
// that wires the last of R3–R7 changes ENFORCEABLE and this test with it.
#[tokio::test]
async fn enforcement_cannot_be_switched_on_while_nothing_applies_it() {
    const { assert!(!ENFORCEABLE) };
    let (_dir, state) = test_state("org-not-enforceable");
    let diag = current(&state, true).await.unwrap()["diagnostics"].as_array().unwrap().clone();
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    body["acknowledge"] = ack_of(&diag);
    let (status, answer, event) = put(&state, &body, ENFORCEABLE).await;
    assert_eq!((status, &answer["code"]), (StatusCode::CONFLICT, &json!("ORG_NOT_READY")));
    assert!(answer["diagnostics"].is_array() && event.is_none());
    let org = stored(&state).await;
    assert!(!org.draft.enforced && org.revision == 1);
}

/// Whether a question to the organization is refused.
async fn refuses(state: &Shared) -> bool {
    state.db.call(|conn| Ok(Applied::now(conn).is_err())).await.unwrap()
}

async fn sql(state: &Shared, sql: &'static str) -> usize {
    state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap()
}

/// The stored rows as they are, damaged or not, but for the switch, the revision and the time.
async fn raw(state: &Shared) -> Vec<String> {
    let read = |conn: &mut rusqlite::Connection| {
        let mut all = Vec::new();
        for table in ["org_settings", "org_positions", "org_departments", "org_members"] {
            let mut stmt = conn.prepare(&format!("SELECT * FROM {table}"))?;
            let names: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for (i, name) in names.iter().enumerate() {
                    if table != "org_settings" || !matches!(name.as_str(), "enforced" | "revision" | "updated_at") {
                        all.push(format!("{table}.{name}={:?}", row.get::<_, rusqlite::types::Value>(i)?));
                    }
                }
            }
        }
        Ok(all)
    };
    state.db.call(read).await.unwrap()
}

// ORG-K: damaged data is told of by every route that needs it, with the place and whether it holds everybody
// up, and nothing is written; the user's switch turns the limits off and leaves the damaged rows alone.
#[tokio::test]
async fn damaged_data_is_shown_and_its_limits_can_be_switched_off() {
    let (_dir, state) = test_state("org-damaged");
    let body = request(&state).await;
    let export =
        json!({ "file": state.db.call(|conn| Ok(super::transfer::export(&store::load(conn)?.draft, true).to_string())).await.unwrap() });
    let mut import = export.clone();
    import["revision"] = json!(1);
    sql(&state, "INSERT INTO org_members (agent_id, limits_json, created_at, updated_at) VALUES ('codex', '{\"maxAttempts\":9}', 1, 1)")
        .await;
    sql(&state, "UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'").await;
    sql(&state, "UPDATE org_settings SET enforced = 1").await;
    let before = raw(&state).await;
    let told = |error: crate::error::ApiError| async move {
        assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("ORG_UNREADABLE")));
        let body = axum::response::IntoResponse::into_response(error).into_body();
        serde_json::from_slice::<Value>(&axum::body::to_bytes(body, 1 << 20).await.unwrap()).unwrap()
    };
    let sentence = "组织架构的数据读不出来：职位“员工”的权限读不懂；成员“codex”的个人限制读不懂。";
    for (enforceable, limits) in [(true, "on"), (false, "off")] {
        let mut expected = json!({ "error": sentence, "code": "ORG_UNREADABLE", "limits": limits });
        if enforceable {
            expected["readable"] = json!({ "switch": true, "rules": true, "positions": false, "departments": true, "members": false });
        }
        assert_eq!(told(current(&state, enforceable).await.unwrap_err()).await, expected);
        assert_eq!(told(edit(&state, body.to_string().as_bytes(), enforceable).await.unwrap_err()).await, expected);
        assert_eq!(told(bring_in(&state, import.to_string().as_bytes(), enforceable).await.unwrap_err()).await, expected);
    }
    assert_eq!(told(preview(&state, export.to_string().as_bytes()).await.unwrap_err()).await["error"], sentence);
    // Looking turns nothing off.
    let enforced =
        async || state.db.call(|conn| Ok(conn.query_row("SELECT enforced FROM org_settings", [], |r| r.get::<_, bool>(0))?)).await.unwrap();
    assert!(enforced().await && refuses(&state).await);

    state.db.call(switch_off).await.unwrap();
    assert!(!enforced().await && !refuses(&state).await);
    assert_eq!(raw(&state).await, before, "nothing else was touched");
    let after = told(current(&state, true).await.unwrap_err()).await;
    assert_eq!((&after["error"], &after["limits"]), (&json!(sentence), &json!("off")));
}

// ORG-K: a lost settings row holds everybody up as damage does, and the switch writes it anew, off.
#[tokio::test]
async fn a_missing_settings_row_is_damage_and_comes_back_switched_off() {
    let (_dir, state) = test_state("org-no-settings");
    assert_eq!(sql(&state, "UPDATE org_settings SET revision = 7, enforced = 1, rule_subtree_dispatch = 1").await, 1);
    // What can be read is switched off as it is changed: with its revision, and the page's own switch.
    let error = state.db.call(switch_off).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("REVISION_CONFLICT")));
    assert!(stored(&state).await.draft.enforced && stored(&state).await.revision == 7);

    sql(&state, "DELETE FROM org_settings").await;
    assert!(refuses(&state).await);
    let error = current(&state, true).await.unwrap_err();
    assert_eq!((error.code, error.message.as_str()), (Some("ORG_UNREADABLE"), "组织架构的数据读不出来：总开关和规则的那一行不见了。"));
    // Nobody can say it was off, so the way out is offered.
    for (enforceable, limits) in [(true, "on"), (false, "off")] {
        let answer = axum::response::IntoResponse::into_response(current(&state, enforceable).await.unwrap_err());
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["limits"], limits);
    }
    state.db.call(switch_off).await.unwrap();
    let org = stored(&state).await;
    assert!(!org.draft.enforced && org.draft.rules == super::model::Rules { subtree_dispatch: false, reviewer_outranks: false });
    assert!(org.revision > 7 && org.draft.positions.len() == 5, "a page that knows an older one takes it");
    assert_eq!(current(&state, true).await.unwrap()["enforced"], json!(false));
}

// R9-R: a position that is gone keeps the organization from being saved, so its limits can be switched off
// without saving it; the page then has it as it was, with a revision of its own.
#[tokio::test]
async fn limits_can_be_switched_off_while_a_position_is_gone() {
    let (_dir, state) = test_state("org-lost-off");
    let mut body = request(&state).await;
    body["members"] = json!([member("claude", Some("pos.gm"), None), member("codex", Some("pos.staff"), None)]);
    assert_eq!(put(&state, &body, true).await.0, StatusCode::OK);
    let lose = "PRAGMA foreign_keys = OFF; UPDATE org_settings SET enforced = 1;
                UPDATE org_members SET position_id = 'pos.gone' WHERE agent_id = 'codex'; PRAGMA foreign_keys = ON;";
    state.db.call(move |conn| Ok(conn.execute_batch(lose)?)).await.unwrap();
    let before = raw(&state).await;
    let mut off = request(&state).await;
    off["enforced"] = json!(false);
    let (status, refused, _) = put(&state, &off, true).await;
    assert_eq!((status, &refused["path"]), (StatusCode::BAD_REQUEST, &json!("members[1].positionId")), "{refused}");

    let revision = stored(&state).await.revision;
    state.db.call(switch_off).await.unwrap();
    let org = current(&state, true).await.unwrap();
    assert_eq!((&org["enforced"], &org["revision"]), (&json!(false), &json!(revision + 1)));
    assert_eq!(raw(&state).await, before, "nothing else was touched");
    // Once nobody's is gone, the page's own switch does it.
    let mut mended = request(&state).await;
    mended["members"][1]["positionId"] = json!("pos.staff");
    assert_eq!(put(&state, &mended, true).await.0, StatusCode::OK);
    let error = state.db.call(switch_off).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("REVISION_CONFLICT")));
}

// R2 acceptance M1: a file whose switch is on, while nothing applies positions, reads as off, can be
// saved as usual, and that save turns it off.
#[tokio::test]
async fn a_switch_left_on_in_the_file_is_not_reported_as_in_force() {
    let (_dir, state) = test_state("org-left-on");
    state.db.call(|conn| Ok(conn.execute("UPDATE org_settings SET enforced = 1", [])?)).await.unwrap();
    assert!(stored(&state).await.draft.enforced);
    assert_eq!(current(&state, false).await.unwrap()["enforced"], json!(false));
    assert_eq!(current(&state, true).await.unwrap()["enforced"], json!(true));

    let mut body = request(&state).await;
    body["enforced"] = json!(false);
    body["positions"][0]["name"] = json!("老板");
    let (status, org, event) = put(&state, &body, false).await;
    assert_eq!((status, &org["enforced"]), (StatusCode::OK, &json!(false)), "{org}");
    assert_eq!(event.unwrap()["org"]["enforced"], json!(false));
    assert!(!stored(&state).await.draft.enforced);
}

// R2, ruling Q4: once something applies positions, switching on needs every error-level finding
// by name, brings no other change along (a template or an import cannot carry it), and is kept.
#[tokio::test]
async fn switching_on_needs_each_finding_acknowledged_and_nothing_else_changed() {
    let (_dir, state) = test_state("org-enforce");
    let mut body = request(&state).await;
    body["departments"] = json!([{ "id": "dept_0000000000000000", "name": "一部", "sortOrder": 0 }]);
    assert_eq!(put(&state, &body, true).await.1["revision"], json!(2));
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    // No CLI is installed here: nobody leads and nobody reviews.
    let mut current_diag = Vec::new();
    for acknowledge in [json!([]), json!(["NO_SUPERVISOR_ELIGIBLE"]), json!(["NO_REVIEWER_PATH", "NO_EXECUTOR_FOR_ROLE"])] {
        body["acknowledge"] = acknowledge.clone();
        let (status, answer, event) = put(&state, &body, true).await;
        assert_eq!((status, &answer["code"], event), (StatusCode::CONFLICT, &json!("ORG_NOT_READY"), None), "{acknowledge}");
        current_diag = answer["diagnostics"].as_array().unwrap().clone();
        assert_eq!(error_codes(&current_diag), ["NO_SUPERVISOR_ELIGIBLE", "NO_REVIEWER_PATH"]);
    }
    body["acknowledge"] = ack_of(&current_diag);

    type Change = fn(&mut Value);
    let changes: [Change; 8] = [
        |b| b["positions"][4]["grants"]["canReview"] = json!(true),
        |b| b["rules"]["subtreeDispatch"] = json!(true),
        |b| drop(b["positions"].as_array_mut().unwrap().remove(0)),
        |b| b["members"] = json!([member("claude", Some("pos.gm"), None)]),
        // Rows that say one thing only.
        |b| b["members"] = json!([member("claude", None, Some("~user"))]),
        |b| {
            b["members"] = json!([member("claude", None, None)]);
            b["members"][0]["personalDuty"] = json!("看管接口");
        },
        |b| {
            b["members"] = json!([member("claude", None, None)]);
            b["members"][0]["limits"] = json!({ "timeLimitSecs": 600 });
        },
        |b| {
            b["members"] = json!([member("claude", None, None)]);
            b["members"][0]["departmentId"] = json!("dept_0000000000000000");
        },
    ];
    for (i, change) in changes.into_iter().enumerate() {
        let mut both = body.clone();
        change(&mut both);
        let (status, answer, _) = put(&state, &both, true).await;
        assert_eq!((status, &answer["path"]), (StatusCode::BAD_REQUEST, &json!("enforced")), "{i}: {answer}");
    }
    assert!(!stored(&state).await.draft.enforced);

    // The page numbers the positions anew and leaves empty rows out; that is no other change.
    for position in body["positions"].as_array_mut().unwrap() {
        position["sortOrder"] = json!(position["sortOrder"].as_i64().unwrap() * 10);
    }
    body["members"] = json!([member("codex", None, None)]);
    let (status, org, event) = put(&state, &body, true).await;
    assert_eq!((status, &org["enforced"], &org["revision"]), (StatusCode::OK, &json!(true), &json!(3)), "{org}");
    assert_eq!(event.unwrap()["org"]["enforced"], json!(true));
    assert!(stored(&state).await.draft.enforced, "stored and read back");

    // Already on: an ordinary save asks for nothing again. Off needs nothing at all.
    body["revision"] = json!(3);
    body.as_object_mut().unwrap().remove("acknowledge");
    body["positions"][0]["name"] = json!("老板");
    assert_eq!(put(&state, &body, true).await.1["revision"], json!(4));
    body["revision"] = json!(4);
    body["enforced"] = json!(false);
    let (status, org, _) = put(&state, &body, true).await;
    assert_eq!((status, &org["enforced"]), (StatusCode::OK, &json!(false)));
    assert!(!stored(&state).await.draft.enforced);
}

// R1 acceptance: `enforced: true` survives storing and reading; `allow` refusing changes nothing.
#[tokio::test]
async fn enforced_is_stored_as_given_and_a_refusal_of_allow_stores_nothing() {
    let (_dir, state) = test_state("org-enforced-stored");
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    let on = draft(&body);
    let refused = on.clone();
    let result = state.db.call(move |conn| Ok(store::replace(conn, 1, refused, |_, _| Err(OrgError::RevisionConflict)))).await.unwrap();
    assert!(matches!(result, Err(OrgError::RevisionConflict)));
    assert!(!stored(&state).await.draft.enforced);
    let (org, changed) = state.db.call(move |conn| Ok(store::replace(conn, 1, on, |_, _| Ok(())).ok())).await.unwrap().unwrap();
    assert!(changed && org.draft.enforced);
    assert_eq!(stored(&state).await, org);
}

// R2: the three templates pass the same checks as a request, and carry neither assignments nor the switch.
#[test]
fn the_templates_are_valid_and_carry_no_switch() {
    let catalog: Value = serde_json::from_str(include_str!("../../assets/org-presets.json")).unwrap();
    let presets = catalog["presets"].as_array().unwrap();
    assert_eq!(presets.iter().map(|p| p["key"].as_str().unwrap()).collect::<Vec<_>>(), ["small", "standard", "strict"]);
    for preset in presets {
        let mut document = preset["document"].clone();
        let fields = document.as_object_mut().unwrap();
        assert_eq!(fields.remove("format"), Some(json!("agentflagship-org-v1")));
        assert!(!fields.contains_key("enforced") && !fields.contains_key("members"), "{}", preset["key"]);
        document["enforced"] = json!(false);
        document["members"] = json!([]);
        let mut draft: Draft = serde_json::from_value(document).unwrap();
        draft.check().unwrap();
    }
}

/// The presets' positions with these members and rules.
fn company(rules: Value, members: Value) -> Draft {
    let catalog: Value = serde_json::from_str(include_str!("../../assets/org-presets.json")).unwrap();
    let positions = catalog["presets"][1]["document"]["positions"].clone();
    serde_json::from_value(json!({ "enforced": false, "rules": rules, "positions": positions, "departments": [], "members": members }))
        .unwrap()
}

// R2: every finding, with a case that has it and the nearest one that does not.
#[test]
fn each_finding_has_its_case() {
    let off = json!({ "subtreeDispatch": false, "reviewerOutranks": false });
    let codes = |found: &[Value]| found.iter().map(|d| d["code"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let two = [agent("claude"), agent("codex")];
    let staffed = |gm: &str, staff: &str| json!([member(gm, Some("pos.gm"), None), member(staff, Some("pos.manager"), Some(gm))]);
    let fine = company(off.clone(), staffed("claude", "codex"));
    assert_eq!(diagnose(&fine, &two, &[]), Vec::<Value>::new());
    assert_eq!(diagnose(&company(off.clone(), json!([])), &two, &[]), Vec::<Value>::new(), "nobody has a position, nobody is restricted");

    // Nobody may lead; then nobody reviews either. Staff take no design and no verify tasks.
    let all_staff = company(off.clone(), json!([member("claude", Some("pos.staff"), None), member("codex", Some("pos.staff"), None)]));
    let found = diagnose(&all_staff, &two, &[]);
    assert_eq!(codes(&found), ["NO_SUPERVISOR_ELIGIBLE", "NO_REVIEWER_PATH", "NO_EXECUTOR_FOR_ROLE", "NO_EXECUTOR_FOR_ROLE"]);
    assert_eq!((&found[2]["role"], &found[3]["role"], &found[2]["severity"]), (&json!("design"), &json!("verify"), &json!("warn")));

    // A session whose supervisor may not lead.
    let sessions =
        [("s1", "codex"), ("s2", "claude"), ("s3", "codex")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let found = diagnose(&fine, &two, &sessions);
    assert_eq!(codes(&found), ["CURRENT_SUPERVISOR_NOT_ELIGIBLE"]);
    assert_eq!((&found[0]["sessionIds"], &found[0]["agentIds"]), (&json!(["s1", "s3"]), &json!(["codex"])));
    assert_eq!(found[0]["severity"], json!("error"));

    // The only one allowed to review cannot run a review today.
    let mut idle = two.clone();
    idle[0].can_run_review = false;
    assert_eq!(codes(&diagnose(&fine, &idle, &[])), ["NO_REVIEWER_PATH"]);

    // The one who may write is not installed, or no workspace member: the general manager writes nothing.
    for change in [|a: &mut Agent| a.installed = false, |a: &mut Agent| a.workspace = false] {
        let mut without = two.clone();
        change(&mut without[1]);
        let found = diagnose(&fine, &without, &[]);
        assert_eq!(found.iter().map(|d| d["role"].as_str().unwrap()).collect::<Vec<_>>(), ["implement", "docs"]);
    }

    // The reviewer must outrank whoever works: a member without a position counts as the lowest rank.
    let outranks = json!({ "subtreeDispatch": false, "reviewerOutranks": true });
    assert_eq!(codes(&diagnose(&company(outranks.clone(), staffed("claude", "codex")), &two, &[])), Vec::<String>::new());
    let mut level = company(outranks, staffed("claude", "codex"));
    level.positions.iter_mut().find(|p| p.id == "pos.manager").unwrap().rank = 2;
    assert_eq!(codes(&diagnose(&level, &two, &[])), ["REVIEWER_RANK_UNSATISFIABLE"]);
    // Somebody whose position is gone does no work, so nobody has to outrank him.
    let mut idle = level.clone();
    idle.members[0].position_id = None;
    assert_eq!(codes(&diagnose(&idle, &two, &[])), ["REVIEWER_RANK_UNSATISFIABLE"]);
    idle.members[1].position_id = Some("pos_0000000000000009".into());
    assert_eq!(codes(&diagnose(&idle, &two, &[])), ["POSITION_LOST"]);
    level.rules.reviewer_outranks = false;
    assert_eq!(codes(&diagnose(&level, &two, &[])), Vec::<String>::new());

    // Dispatch only downwards: a leader without anybody below.
    let downwards = json!({ "subtreeDispatch": true, "reviewerOutranks": false });
    assert_eq!(codes(&diagnose(&company(downwards.clone(), staffed("claude", "codex")), &two, &[])), Vec::<String>::new());
    let lone = company(downwards, json!([member("claude", Some("pos.gm"), None), member("codex", Some("pos.manager"), None)]));
    let found = diagnose(&lone, &two, &[]);
    assert_eq!((codes(&found), &found[0]["agentIds"]), (vec!["SUBTREE_EMPTY".to_string()], &json!(["claude"])));

    // A position that is not there: its holder counts for nothing, and is named.
    let mut lost = fine.clone();
    lost.members[1].position_id = Some("pos_0000000000000009".into());
    let found = diagnose(&lost, &two, &[Supervised { session_id: "s1".into(), agent_id: "codex".into() }]);
    let nobody = ["CURRENT_SUPERVISOR_NOT_ELIGIBLE", "NO_EXECUTOR_FOR_ROLE", "NO_EXECUTOR_FOR_ROLE", "POSITION_LOST"];
    assert_eq!(
        (codes(&found), &found[3]["agentIds"], &found[3]["severity"]),
        (nobody.map(String::from).to_vec(), &json!(["codex"]), &json!("error"))
    );

    // A tool this version does not have: only told, by the position's name.
    let mut tools = fine.clone();
    tools.positions[0].grants.mcp_tools = Some(vec!["find_symbol".into(), "read_minds".into()]);
    tools.positions[1].grants.mcp_tools = Some(vec!["find_symbol".into()]);
    let found = diagnose(&tools, &two, &[]);
    assert_eq!((codes(&found), &found[0]["severity"]), (vec!["UNKNOWN_MCP_TOOL".to_string()], &json!("warn")));
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.contains(&tools.positions[0].name) && !message.contains(&tools.positions[1].name), "{message}");

    // A row or a superior nobody knows any more; the user is no member.
    let gone = company(off, json!([member("claude", Some("pos.gm"), Some("~user")), member("old", None, Some("older"))]));
    let found = diagnose(&gone, &two, &[]);
    assert_eq!((codes(&found), &found[0]["agentIds"]), (vec!["UNKNOWN_MEMBER".to_string()], &json!(["old", "older"])));
}

// R2: positions and departments are told apart by name, compared as stored (trimmed); as many
// members as the limit pass, one more does not; a long chain and a circle at its end are found in
// one pass, and the circle's first member is named.
#[test]
fn names_differ_and_members_are_limited() {
    let company = || company(json!({ "subtreeDispatch": false, "reviewerOutranks": false }), json!([]));
    let path = |mut draft: Draft| draft.check().map_err(|p| p.path);
    let mut twice = company();
    twice.positions[4].name = " 总监 ".into();
    assert_eq!(path(twice), Err("positions[4].name".into()));
    let department =
        |id: u8, name: &str| serde_json::from_value(json!({ "id": format!("dept_{id:016x}"), "name": name, "sortOrder": 0 })).unwrap();
    let mut twice = company();
    twice.departments = vec![department(1, "前端部"), department(2, "前端部 ")];
    assert_eq!(path(twice), Err("departments[1].name".into()));

    let line = |count: usize, last: Option<&str>| {
        let mut draft = company();
        draft.members = (0..count)
            .map(|i| {
                let to = (i + 1 < count).then(|| format!("m{}", i + 1)).or(last.map(str::to_string));
                serde_json::from_value(member(&format!("m{i}"), None, to.as_deref())).unwrap()
            })
            .collect();
        draft
    };
    let max = super::model::MEMBERS_MAX;
    assert_eq!(path(line(max, None)), Ok(()));
    assert_eq!(path(line(max + 1, None)), Err("members".into()));
    let onto = format!("m{}", max - 3);
    assert_eq!(path(line(max, Some(&onto))), Err(format!("members[{}].reportsTo", max - 3)));
    assert_eq!(path(line(max, Some("m0"))), Err("members[0].reportsTo".into()));
}

// R2 acceptance, suggestion 3: the answer gives each row's own two times, not one of them twice.
#[tokio::test]
async fn a_row_is_answered_with_both_its_times() {
    let (_dir, state) = test_state("org-times");
    let mut body = request(&state).await;
    body["departments"] = json!([{ "id": "dept_0000000000000000", "name": "一部", "sortOrder": 0 }]);
    body["members"] = json!([member("claude", None, Some("~user"))]);
    put(&state, &body, ENFORCEABLE).await;
    state
        .db
        .call(|conn| {
            conn.execute("UPDATE org_settings SET updated_at = 9", [])?;
            for (i, table) in ["org_positions", "org_departments", "org_members"].iter().enumerate() {
                conn.execute(&format!("UPDATE {table} SET created_at = ?1, updated_at = ?2"), [i as i64 + 1, i as i64 + 11])?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let org = current(&state, ENFORCEABLE).await.unwrap();
    let times = |row: &Value| (row["createdAt"].as_i64().unwrap(), row["updatedAt"].as_i64().unwrap());
    assert_eq!((times(&org["positions"][0]), times(&org["departments"][0]), times(&org["members"][0])), ((1, 11), (2, 12), (3, 13)));
    assert_eq!(org["updatedAt"], json!(9));
}

// R2 acceptance, suggestion 3: whether the Claude CLI counts as a reviewer follows the user's
// permission for a project.
#[tokio::test]
async fn the_cli_review_permission_counts_in_the_findings() {
    let (_dir, state) = test_state("org-cli-review");
    *state.cli_store.write().unwrap() =
        vec![json!({ "id": "claude", "name": "claude", "displayName": "Claude", "installed": true, "executablePath": "/fixture/claude" })];
    for (allowed, blocked) in [(None, true), (Some(false), true), (Some(true), false)] {
        if let Some(allowed) = allowed {
            let patch = json!({ "cliReviewByWorkspace": { state.workspace.clone(): allowed } });
            state.db.call(move |conn| crate::orchestrator::store::save_policy(conn, &patch)).await.unwrap();
        }
        let org = current(&state, ENFORCEABLE).await.unwrap();
        let found = error_codes(org["diagnostics"].as_array().unwrap()).contains(&"NO_REVIEWER_PATH");
        assert_eq!(found, blocked, "{allowed:?}: {}", org["diagnostics"]);
    }
}

// Ruling: while the switch is on, a change that adds an error-level finding (a template, a new
// position for a session's supervisor) is stored only once that finding is accepted by name. What was
// there before is not asked again, and a finding that now concerns another member is a new one.
#[tokio::test]
async fn a_change_while_enforced_needs_its_new_findings_acknowledged() {
    let (_dir, state) = test_state("org-enforced-change");
    *state.cli_store.write().unwrap() = ["claude", "codex"]
        .map(|id| json!({ "id": id, "name": id, "displayName": id, "installed": true, "executablePath": format!("/fixture/{id}") }))
        .into();
    state
        .db
        .call(|conn| {
            for supervisor in ["claude", "codex"] {
                let session = crate::repo::NewSession {
                    title: None,
                    workspace_path: None,
                    supervisor_agent_id: Some(supervisor.into()),
                    require_plan_approval: None,
                };
                crate::repo::create_session(conn, session, "/w", "claude")?;
            }
            Ok(())
        })
        .await
        .unwrap();
    // On, with the one finding there is anyway: nobody can review here.
    let initial_diag = current(&state, true).await.unwrap()["diagnostics"].as_array().unwrap().clone();
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    body["acknowledge"] = ack_of(&initial_diag);
    assert_eq!(put(&state, &body, true).await.0, StatusCode::OK);

    let save = async |members: Value, acknowledge: Value| {
        let mut body = request(&state).await;
        body["members"] = members;
        body["acknowledge"] = acknowledge;
        put(&state, &body, true).await
    };
    let staff = |id: &str| member(id, Some("pos.staff"), None);
    let lead = |id: &str| member(id, Some("pos.gm"), None);

    // An ordinary change asks nothing, though the old finding is still there.
    assert_eq!(save(json!([lead("claude")]), json!([])).await.0, StatusCode::OK);
    // `claude` leads a session and may not lead any more.
    let before = stored(&state).await;
    let mut refused_diag = Vec::new();
    for acknowledge in [json!([]), ack_of(&initial_diag)] {
        let (status, answer, event) = save(json!([staff("claude")]), acknowledge).await;
        assert_eq!((status, &answer["code"], event), (StatusCode::CONFLICT, &json!("ORG_NOT_READY"), None), "{answer}");
        refused_diag = answer["diagnostics"].as_array().unwrap().clone();
        assert!(error_codes(&refused_diag).contains(&"CURRENT_SUPERVISOR_NOT_ELIGIBLE"));
    }
    assert_eq!(stored(&state).await, before, "nothing was stored");
    let claude_ack = ack_of(&refused_diag);
    assert_eq!(save(json!([staff("claude")]), claude_ack).await.0, StatusCode::OK);
    // The same finding about the same member: known. About another one: new, although the code is not.
    let mut limited = staff("claude");
    limited["personalDuty"] = json!("看管接口");
    assert_eq!(save(json!([limited]), json!([])).await.0, StatusCode::OK);
    assert_eq!(save(json!([lead("claude"), staff("codex")]), json!([])).await.0, StatusCode::CONFLICT);
    // A way out is never barred: fewer findings, or the switch off, whatever comes with it.
    assert_eq!(save(json!([lead("claude")]), json!([])).await.0, StatusCode::OK);
    let mut off = request(&state).await;
    off["enforced"] = json!(false);
    off["members"] = json!([staff("claude"), staff("codex")]);
    assert_eq!(put(&state, &off, true).await.0, StatusCode::OK);
}

/// `[{ positionId, from, to }]`.
fn rows(list: &[(&str, i64, i64)]) -> Value {
    json!(list.iter().map(|(id, from, to)| json!({ "positionId": id, "from": from, "to": to })).collect::<Vec<_>>())
}

// OT1: this is about money, so the kernel does not leave it to a page. The multiplier of a stored position
// changes only with a row that says from what to what; anything else is refused with what is true.
#[tokio::test]
async fn a_stored_multiplier_changes_only_with_its_row() {
    const ANEW: &str = "pos_00000000000000aa";
    let (_dir, state) = test_state("org-pay-guard");
    let mut start = request(&state).await;
    assert_eq!((&start["positions"][2]["id"], &start["positions"][2]["name"]), (&json!("pos.director"), &json!("总监")));
    start["positions"][2]["payMultiplierPct"] = json!(150);
    start["payChanges"] = rows(&[("pos.director", 100, 150)]);
    let (status, answer, _) = put(&state, &start, ENFORCEABLE).await;
    assert_eq!((status, &answer["positions"][2]["payMultiplierPct"]), (StatusCode::OK, &json!(150)), "{answer}");

    let good = request(&state).await;
    let before = stored(&state).await;
    type Change = fn(&mut Value);
    let less: Change = |b| b["positions"][2]["payMultiplierPct"] = json!(100);
    let anew: Change = |b| {
        b["positions"][2]["id"] = json!(ANEW);
        b["positions"][2]["name"] = json!(" 总监 ");
        b["positions"][2]["payMultiplierPct"] = json!(100);
    };
    let same: Change = |_| {};
    let one = |id: &str| json!([{ "positionId": id, "name": "总监", "stored": 150, "requested": 100 }]);
    let refused: [(&str, Change, Option<Value>, Value); 9] = [
        ("no list", less, None, one("pos.director")),
        ("an empty list", less, Some(rows(&[])), one("pos.director")),
        ("not what is stored", less, Some(rows(&[("pos.director", 200, 100)])), one("pos.director")),
        ("not what is asked for", less, Some(rows(&[("pos.director", 150, 120)])), one("pos.director")),
        ("another position", less, Some(rows(&[("pos.staff", 150, 100)])), one("pos.director")),
        ("a row too many", less, Some(rows(&[("pos.director", 150, 100), ("pos.staff", 100, 100)])), one("pos.director")),
        ("made anew under its name", anew, None, one(ANEW)),
        ("made anew, the row of the old one", anew, Some(rows(&[("pos.director", 150, 100)])), one(ANEW)),
        ("a row and no change", same, Some(rows(&[("pos.director", 150, 100)])), json!([])),
    ];
    for (what, change, said, differences) in refused {
        let mut body = good.clone();
        // Something else in the same request is not stored either.
        body["positions"][0]["name"] = json!("老板");
        change(&mut body);
        if let Some(said) = said {
            body["payChanges"] = said;
        }
        let (status, answer, event) = put(&state, &body, ENFORCEABLE).await;
        assert_eq!((status, &answer["code"]), (StatusCode::CONFLICT, &json!("ORG_PAY_NOT_CONFIRMED")), "{what}: {answer}");
        assert_eq!((&answer["payDifferences"], event), (&differences, None), "{what}");
        assert_eq!(stored(&state).await, before, "{what}");
    }
    for (path, said) in [
        ("payChanges", Value::Null),
        ("payChanges[0]", json!([{ "positionId": "pos.director", "from": 150 }])),
        ("payChanges[0]", json!([{ "positionId": "pos.director", "from": 150, "to": 100, "all": true }])),
        ("payChanges[1]", rows(&[("pos.director", 150, 100), ("pos.director", 150, 100)])),
    ] {
        let mut body = good.clone();
        less(&mut body);
        body["payChanges"] = said;
        let (status, answer, _) = put(&state, &body, ENFORCEABLE).await;
        assert_eq!((status, &answer["code"], &answer["path"]), (StatusCode::BAD_REQUEST, &json!("INVALID_ORG"), &json!(path)), "{answer}");
    }

    // The right row, for a position made anew too; none for a new position or for one that keeps its multiplier.
    let mut body = good.clone();
    body["positions"][2]["name"] = json!("主管");
    body["positions"].as_array_mut().unwrap().push(json!(null));
    body["positions"][5] = good["positions"][4].clone();
    (body["positions"][5]["id"], body["positions"][5]["name"]) = (json!("pos_00000000000000bb"), json!("总监"));
    (body["positions"][5]["payMultiplierPct"], body["positions"][5]["sortOrder"]) = (json!(300), json!(9));
    let (status, answer, _) = put(&state, &body, ENFORCEABLE).await;
    assert_eq!(status, StatusCode::OK, "the director is still there under another name, so this one is new: {answer}");
    let mut body = good;
    anew(&mut body);
    body["revision"] = json!(3);
    body["positions"][2]["name"] = json!("主管");
    body["payChanges"] = rows(&[(ANEW, 150, 100)]);
    let (status, answer, _) = put(&state, &body, ENFORCEABLE).await;
    assert_eq!((status, &answer["positions"][2]["payMultiplierPct"]), (StatusCode::OK, &json!(100)), "{answer}");
}

// Whatever a request without a list does to the positions, no stored one pays another multiplier afterwards;
// and one with the list the refusal gave is stored.
#[tokio::test]
async fn no_request_without_a_list_changes_a_stored_multiplier() {
    let (_dir, state) = test_state("org-pay-random");
    let mut seed = 0x5eed_1226_u64;
    let mut below = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % n as u64).unwrap()
    };
    let (mut refused, mut saved, mut anew) = (0, 0, 0);
    for round in 0..600 {
        let before = stored(&state).await;
        let mut body = request(&state).await;
        let positions = body["positions"].as_array_mut().unwrap();
        for step in 0..=below(3) {
            let at = below(positions.len());
            let fresh = json!(format!("pos_{:016x}", round * 8 + step));
            match below(5) {
                0 if positions.len() > 2 => drop(positions.remove(at)),
                1 if positions.len() < 12 => {
                    let mut position = positions[at].clone();
                    (position["id"], position["name"]) = (fresh, json!(format!("新{round}-{step}")));
                    position["payMultiplierPct"] = json!(50 + below(251));
                    positions.push(position);
                }
                2 => positions[at]["name"] = json!(format!("改{round}-{step}")),
                3 => positions[at]["id"] = fresh,
                _ => positions[at]["payMultiplierPct"] = json!([100, 150, 200][below(3)]),
            }
        }
        // A position is the stored one of its id, or else of its name if that one's id is gone.
        let wanted = body["positions"].as_array().unwrap().clone();
        let stored_pct = |p: &Value| {
            let old = &before.draft.positions;
            let by_id = old.iter().find(|o| p["id"] == json!(o.id));
            let by_name = || old.iter().find(|o| p["name"] == json!(o.name) && wanted.iter().all(|w| w["id"] != json!(o.id)));
            by_id.or_else(by_name).map(|o| o.pay_multiplier_pct)
        };
        let changes = wanted.iter().any(|p| stored_pct(p).is_some_and(|pct| p["payMultiplierPct"] != json!(pct)));
        anew +=
            usize::from(wanted.iter().any(|p| stored_pct(p).is_some() && before.draft.positions.iter().all(|o| p["id"] != json!(o.id))));
        let (status, answer, _) = put(&state, &body, ENFORCEABLE).await;
        assert_eq!(status, if changes { StatusCode::CONFLICT } else { StatusCode::OK }, "round {round}: {answer}");
        if !changes {
            saved += 1;
            continue;
        }
        refused += 1;
        assert_eq!(stored(&state).await, before, "round {round}");
        let told = answer["payDifferences"].as_array().unwrap();
        body["payChanges"] =
            told.iter().map(|d| json!({ "positionId": d["positionId"], "from": d["stored"], "to": d["requested"] })).collect();
        let (status, answer, _) = put(&state, &body, ENFORCEABLE).await;
        assert_eq!(status, StatusCode::OK, "round {round}: {answer}");
    }
    assert!(refused > 100 && saved > 100 && anew > 50, "{refused} {saved} {anew}");
}

/// The code of the click on `关掉限制`, or of the one on `修好开关并关掉限制`.
async fn click(state: &Shared, repair: Option<&str>) -> Option<&'static str> {
    let query = SwitchOffQuery { repair: repair.map(str::to_string) };
    routes::switch_off(axum::extract::State(state.clone()), axum::extract::Query(query)).await.err().map(|error| error.code.unwrap())
}

// A save that could not switch the limits off tells the way out, and only the question for it sets anything aside.
#[tokio::test]
async fn a_switch_that_takes_no_writing_is_told_by_the_save_and_mended_only_when_asked_for() {
    let (_dir, state) = test_state("org-switch-routes");
    sql(&state, "UPDATE org_settings SET enforced = 1").await;
    sql(&state, "CREATE TRIGGER t BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(ABORT, 'x'); END").await;
    let mut body = request(&state).await;
    body["enforced"] = json!(false);
    let error = edit(&state, body.to_string().as_bytes(), true).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("ORG_SWITCH_DAMAGED")), "{}", error.message);

    // As the page finds it, it is a position that is gone.
    let gone = "PRAGMA foreign_keys = OFF;
        INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES ('codex', 'pos.gone', '{}', 1, 1)";
    state.db.call(move |conn| Ok(conn.execute_batch(gone)?)).await.unwrap();
    for repair in [None, Some("false")] {
        assert_eq!(click(&state, repair).await, Some("ORG_SWITCH_DAMAGED"), "{repair:?}");
        assert!(stored(&state).await.draft.enforced);
    }
    assert_eq!(click(&state, Some("yes")).await, Some("INVALID_ORG"));
    assert!(stored(&state).await.draft.enforced);
    assert_eq!(click(&state, Some("true")).await, None);
    assert!(!stored(&state).await.draft.enforced);
}

// Without the list of members no save goes through, also not the one that is to switch the limits off: that one is told
// that they still hold, why, and that the switch alone can go off. Any other is told as before.
#[tokio::test]
async fn switching_off_without_the_list_of_members_says_what_helps() {
    let (_dir, state) = test_state("org-routes-no-list");
    sql(&state, "UPDATE org_settings SET enforced = 1").await;
    let mut body = request(&state).await;
    state
        .db
        .call(|conn| Ok(conn.execute_batch("PRAGMA foreign_keys = OFF; ALTER TABLE custom_agents RENAME TO elsewhere")?))
        .await
        .unwrap();
    body["enforced"] = json!(true);
    assert_eq!(edit(&state, body.to_string().as_bytes(), true).await.unwrap_err().code, Some("INTERNAL_ERROR"));
    body["enforced"] = json!(false);
    assert_eq!(edit(&state, body.to_string().as_bytes(), false).await.unwrap_err().code, Some("INTERNAL_ERROR"));
    let error = edit(&state, body.to_string().as_bytes(), true).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("ORG_SWITCH_NOT_REACHED")));
    assert!(error.message.contains("自建成员的名单读不出来") && error.message.contains("单独关掉限制"), "{}", error.message);
    assert_eq!(click(&state, None).await, Some("ORG_SWITCH_NOT_REACHED"));
    assert!(stored(&state).await.draft.enforced);
    assert_eq!(click(&state, Some("true")).await, None);
    assert!(!stored(&state).await.draft.enforced);
}

// Every answer that carries the organization tells it for as long as the limits are off, and the save that turns them on
// ends it.
#[tokio::test]
async fn that_the_limits_went_off_with_a_rule_lost_stays_told() {
    let (_dir, state) = test_state("org-routes-told");
    assert_eq!(current(&state, true).await.unwrap().get("switchedOff"), None);
    sql(&state, "UPDATE org_settings SET enforced = 1, rule_subtree_dispatch = 1").await;
    sql(&state, "DELETE FROM org_settings").await;
    state.db.call(switch_off).await.unwrap();
    let told = current(&state, true).await.unwrap()["switchedOff"].clone();
    assert_eq!((&told["repaired"], &told["rulesLost"]), (&json!(false), &json!(["subtreeDispatch", "reviewerOutranks"])));
    let mut body = request(&state).await;
    body["rules"]["subtreeDispatch"] = json!(true);
    let (status, answer, event) = put(&state, &body, true).await;
    assert_eq!((status, &answer["switchedOff"]), (StatusCode::OK, &told));
    assert_eq!(event.unwrap()["org"]["switchedOff"], told);
    let file = routes::export_file(&state, true).await.unwrap();
    let import = json!({ "revision": stored(&state).await.revision, "file": file.to_string() });
    let (status, answer, _) = bring_in(&state, import.to_string().as_bytes(), true).await.unwrap();
    assert_eq!((status, &answer["switchedOff"]), (StatusCode::OK, &told), "{answer}");
    let diag = current(&state, true).await.unwrap()["diagnostics"].as_array().unwrap().clone();
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    body["acknowledge"] = ack_of(&diag);
    let (status, answer, _) = put(&state, &body, true).await;
    assert_eq!((status, answer.get("switchedOff")), (StatusCode::OK, None), "{answer}");
    let mut body = request(&state).await;
    body["enforced"] = json!(false);
    let (status, answer, _) = put(&state, &body, true).await;
    assert_eq!((status, answer.get("switchedOff")), (StatusCode::OK, None), "that was another time");
}

// Who could be another member may do nothing, so the check counts on neither of them.
#[test]
fn nobody_counts_on_members_who_cannot_be_told_apart() {
    let org = store::load(&crate::util::test_conn("org-check-twins")).unwrap().draft;
    let codes = |ids: &[&str]| -> Vec<String> {
        let agents: Vec<Agent> = ids.iter().map(|id| agent(id)).collect();
        let sessions = [Supervised { session_id: "s".into(), agent_id: ids[0].into() }];
        diagnose(&org, &agents, &sessions).iter().map(|d| d["code"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(codes(&["qwen", "codex"]), [""; 0]);
    let twins = codes(&["qwen", "Qwen"]);
    for code in ["NO_SUPERVISOR_ELIGIBLE", "CURRENT_SUPERVISOR_NOT_ELIGIBLE", "NO_REVIEWER_PATH", "NO_EXECUTOR_FOR_ROLE", "MEMBER_ID_CLASH"]
    {
        assert!(twins.iter().any(|c| c == code), "{code}: {twins:?}");
    }
}

// ORG-ACK: same code (CURRENT_SUPERVISOR_NOT_ELIGIBLE) but another session was opened since the
// user saw the findings -> the old acknowledgement must be refused with 409 ORG_NOT_READY.
#[tokio::test]
async fn a_stale_acknowledge_for_changed_sessions_is_refused() {
    let (_dir, state) = test_state("org-ack-stale-session");
    *state.cli_store.write().unwrap() = ["claude", "codex"]
        .map(|id| json!({ "id": id, "name": id, "displayName": id, "installed": true, "executablePath": format!("/fixture/{id}") }))
        .into();
    let patch = json!({ "cliReviewByWorkspace": { state.workspace.clone(): true } });
    state.db.call(move |conn| crate::orchestrator::store::save_policy(conn, &patch)).await.unwrap();
    let mut setup = request(&state).await;
    setup["members"] = json!([member("claude", Some("pos.gm"), None), member("codex", Some("pos.staff"), None)]);
    assert_eq!(put(&state, &setup, true).await.0, StatusCode::OK);
    let add_session = async || {
        state
            .db
            .call(|conn| {
                let session = crate::repo::NewSession {
                    title: None,
                    workspace_path: None,
                    supervisor_agent_id: Some("codex".into()),
                    require_plan_approval: None,
                };
                crate::repo::create_session(conn, session, "/w", "claude")?;
                Ok(())
            })
            .await
            .unwrap()
    };
    add_session().await;
    let first = current(&state, true).await.unwrap();
    let first_errors: Vec<Value> = first["diagnostics"].as_array().unwrap().iter().filter(|d| d["severity"] == "error").cloned().collect();
    assert_eq!(error_codes(&first_errors), ["CURRENT_SUPERVISOR_NOT_ELIGIBLE"]);
    let stale_ack: Value = if first_errors[0].get("digest").is_some() {
        json!(first_errors.iter().map(|d| json!({ "code": d["code"], "digest": d["digest"] })).collect::<Vec<_>>())
    } else {
        json!(["CURRENT_SUPERVISOR_NOT_ELIGIBLE"])
    };
    // Another session led by the same barred supervisor opens before the user saves.
    add_session().await;
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    body["acknowledge"] = stale_ack;
    let (status, answer, event) = put(&state, &body, true).await;
    assert_eq!((status, &answer["code"], event), (StatusCode::CONFLICT, &json!("ORG_NOT_READY"), None), "{answer}");
    assert!(!stored(&state).await.draft.enforced);
}

// ORG-ACK: legacy client sending code-only without digest is treated as unacknowledged (409).
// Extra acknowledgements for findings that disappeared do not cause an error and do not allow others.
#[tokio::test]
async fn acknowledge_without_digest_is_refused_with_409() {
    let (_dir, state) = test_state("org-ack-no-digest");
    let ack_obj = |code: &str, digest: Option<&str>| match digest {
        Some(d) => json!({ "code": code, "digest": d }),
        None => json!({ "code": code }),
    };
    for stale in [
        json!(["NO_SUPERVISOR_ELIGIBLE", "NO_REVIEWER_PATH"]),
        json!([ack_obj("NO_SUPERVISOR_ELIGIBLE", None), ack_obj("NO_REVIEWER_PATH", Some(""))]),
    ] {
        let mut body = request(&state).await;
        body["enforced"] = json!(true);
        body["acknowledge"] = stale;
        let (status, answer, event) = put(&state, &body, true).await;
        assert_eq!((status, &answer["code"], event), (StatusCode::CONFLICT, &json!("ORG_NOT_READY"), None), "{answer}");
        assert!(!stored(&state).await.draft.enforced);
    }
    // Extra item for a vanished finding is allowed alongside valid acknowledgements, but never lets an unacknowledged finding pass.
    let diag = current(&state, true).await.unwrap()["diagnostics"].as_array().unwrap().clone();
    let mut extra = ack_of(&diag).as_array().unwrap().clone();
    extra.push(ack_obj("POSITION_LOST", Some("vanished000000000000000000000000")));
    let mut body = request(&state).await;
    body["enforced"] = json!(true);
    body["acknowledge"] = json!(extra);
    assert_eq!(put(&state, &body, true).await.0, StatusCode::OK);
}

// ORG-ACK: digest is deterministic and independent of the input order of involved objects.
#[test]
fn finding_digest_is_stable_and_order_independent() {
    let off = json!({ "subtreeDispatch": false, "reviewerOutranks": false });
    let fine = company(off, json!([member("claude", Some("pos.gm"), None), member("codex", Some("pos.staff"), None)]));
    let agents_a = [agent("claude"), agent("codex")];
    let agents_b = [agent("codex"), agent("claude")];
    let sessions_a = [("s1", "codex"), ("s2", "codex")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let sessions_b = [("s2", "codex"), ("s1", "codex")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let d1 = diagnose(&fine, &agents_a, &sessions_a);
    let d2 = diagnose(&fine, &agents_a, &sessions_a);
    let d3 = diagnose(&fine, &agents_b, &sessions_b);
    let digest = |list: &[Value]| list[0]["digest"].as_str().expect("error finding must carry digest").to_string();
    assert!(!digest(&d1).is_empty());
    assert_eq!(digest(&d1), digest(&d2), "same data computed twice");
    assert_eq!(digest(&d1), digest(&d3), "shuffled object order");
    let sessions_c = [("s1", "codex"), ("s3", "codex")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let d4 = diagnose(&fine, &agents_a, &sessions_c);
    assert_ne!(digest(&d1), digest(&d4), "different session changes digest");
}

// ORGACK2: every error-level diagnostic code is emitted at most once by `diagnose`
// (multiple affected sessions, lost-position members, or clashing ids are aggregated into one finding per code).
#[test]
fn diagnose_emits_at_most_one_finding_per_error_code() {
    let assert_unique = |findings: &[Value]| -> Vec<String> {
        let mut codes: Vec<String> =
            findings.iter().filter(|d| d["severity"] == "error").map(|d| d["code"].as_str().unwrap().to_string()).collect();
        let before = codes.len();
        codes.sort();
        codes.dedup();
        assert_eq!(before, codes.len(), "duplicate error code in findings: {findings:?}");
        codes
    };

    // Case 1: no supervisor, multiple barred sessions, no reviewer path, multiple lost positions, multiple twin groups.
    let mut org_a = company(
        json!({ "subtreeDispatch": true, "reviewerOutranks": true }),
        json!([
            member("claude", Some("pos.staff"), None),
            member("codex", Some("pos.staff"), None),
            member("lost1", Some("pos.gone_a"), None),
            member("lost2", Some("pos.gone_b"), None),
            member("twinA", Some("pos.staff"), None),
            member("twina", Some("pos.staff"), None),
            member("twinB", Some("pos.staff"), None),
            member("twinb", Some("pos.staff"), None),
        ]),
    );
    org_a.positions.retain(|p| p.id != "pos.gone_a" && p.id != "pos.gone_b");
    let agents_a = ["claude", "codex", "lost1", "lost2", "twinA", "twina", "twinB", "twinb"].map(agent);
    let sessions_a =
        [("s1", "claude"), ("s2", "codex"), ("s3", "lost1")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let codes_a = assert_unique(&diagnose(&org_a, &agents_a, &sessions_a));
    for expected in ["NO_SUPERVISOR_ELIGIBLE", "CURRENT_SUPERVISOR_NOT_ELIGIBLE", "NO_REVIEWER_PATH", "POSITION_LOST", "MEMBER_ID_CLASH"] {
        assert!(codes_a.iter().any(|c| c == expected), "expected {expected} in {codes_a:?}");
    }

    // Case 2: reviewer exists but rank is unsatisfiable alongside multiple barred sessions, lost positions, and twins.
    let org_b = company(
        json!({ "subtreeDispatch": true, "reviewerOutranks": true }),
        json!([
            member("claude", Some("pos.manager"), None),
            member("codex", Some("pos.gm"), None),
            member("gemini", Some("pos.staff"), None),
            member("lost1", Some("pos.gone_a"), None),
            member("lost2", Some("pos.gone_b"), None),
            member("twinA", Some("pos.staff"), None),
            member("twina", Some("pos.staff"), None),
        ]),
    );
    let mut reviewer = agent("claude");
    reviewer.can_run_review = true;
    let mut agents_b = vec![reviewer];
    agents_b.extend(["codex", "gemini", "lost1", "lost2", "twinA", "twina"].map(agent));
    let sessions_b = [("s1", "gemini"), ("s2", "lost1")].map(|(s, a)| Supervised { session_id: s.into(), agent_id: a.into() });
    let mut org_b = org_b;
    // Make `pos.manager` able to supervise & review while lower rank (4) than `pos.gm` (2) which cannot supervise/review.
    for p in &mut org_b.positions {
        if p.id == "pos.manager" {
            p.grants.can_supervise = true;
            p.grants.can_review = true;
        }
        if p.id == "pos.gm" {
            p.grants.can_supervise = false;
            p.grants.can_review = false;
        }
    }
    let codes_b = assert_unique(&diagnose(&org_b, &agents_b, &sessions_b));
    for expected in ["CURRENT_SUPERVISOR_NOT_ELIGIBLE", "REVIEWER_RANK_UNSATISFIABLE", "POSITION_LOST", "MEMBER_ID_CLASH"] {
        assert!(codes_b.iter().any(|c| c == expected), "expected {expected} in {codes_b:?}");
    }
}
