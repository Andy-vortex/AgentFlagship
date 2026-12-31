//! The thirteen /api/world operations. One line per path below.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};

use super::profile;
use crate::error::ApiResult;
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/world", get(world))
        .route("/api/world/profile", patch(update_world_profile))
        .route("/api/world/catalog", get(catalog))
        .route("/api/world/members/{agentId}", patch(update_member))
        .route("/api/world/members/{agentId}/equipment/{slot}", put(equip).delete(unequip))
        .route("/api/world/layout/placements/{ownedId}", put(place).delete(put_away))
        .route("/api/world/layout/decor/{slot}", put(choose_decor).delete(clear_decor))
        .route("/api/world/ledger", get(ledger))
        .route("/api/world/purchases", post(purchase))
        .route("/api/world/milestones/seen", put(mark_milestones_seen))
}

/// Route 1: `GET /api/world` → `WorldSnapshot`; 503 `WORLD_LEDGER_CORRUPT` while the ledger is.
async fn world(State(state): State<Shared>) -> ApiResult<Response> {
    super::ensure_ledger_ok()?;
    let known = known_agents(&state).await?;
    let snapshot = state.db.call(move |conn| snapshot(conn, &known)).await?;
    Ok(json_response(StatusCode::OK, snapshot))
}

/// Ids of the current `AgentInfo` list: the members with `known: true`.
async fn known_agents(state: &Shared) -> ApiResult<Vec<String>> {
    Ok(state.agents(None).await?.iter().filter_map(|agent| agent["id"].as_str().map(str::to_string)).collect())
}

/// The `WorldSnapshot`, read in one transaction so its parts agree with each other.
fn snapshot(conn: &mut Connection, known: &[String]) -> ApiResult<Value> {
    // Only reads, so it never waits for a writer.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
    let world = profile::world_profile(&tx)?;
    let members = profile::member_profiles(&tx, known)?;
    // `balances`, `inventory`, `catalogVersion`, `ledgerHead`, in this order.
    let ledger = super::ledger::snapshot_fields(&tx)?;
    let layout = super::layout::layout(&tx)?;
    let quarantined = super::layout::quarantined(&tx)?;
    // `milestones`, `memberStats` and `milestonesSeen`.
    let milestones = super::milestones::snapshot_fields(&tx)?;
    tx.commit()?;
    let mut snapshot = serde_json::Map::new();
    snapshot.insert("world".into(), world);
    snapshot.insert("members".into(), Value::Array(members));
    snapshot.extend(ledger);
    snapshot.insert("layout".into(), layout);
    snapshot.insert("quarantined".into(), quarantined.into());
    snapshot.extend(milestones);
    Ok(Value::Object(snapshot))
}

/// Route 2: `PATCH /api/world/profile` (`UpdateWorldProfileRequest`) → `{ world }`, `WORLD_PROFILE_UPDATED`.
async fn update_world_profile(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let (answer, event) = rename_world(&state, &bytes).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(StatusCode::OK, answer))
}

/// Route 2 without the socket side: the answer, and the event to send (only after a real change,
/// once the transaction is committed).
async fn rename_world(state: &Shared, bytes: &[u8]) -> ApiResult<(Value, Option<Value>)> {
    let request: Value = parse_json(bytes, "世界资料参数无效", "INVALID_WORLD_PROFILE")?;
    let (world, changed) = state.db.call(move |conn| profile::update_world(conn, &request)).await?;
    let event = changed.then(|| profile::world_event(&world));
    Ok((json!({ "world": world }), event))
}

/// Route 3: `GET /api/world/catalog` → `WorldCatalog`.
async fn catalog(State(state): State<Shared>) -> ApiResult<Response> {
    let _ = state;
    Ok(super::catalog::response())
}

/// Route 4: `PATCH /api/world/members/{agentId}` (`UpdateMemberProfileRequest`) → `{ member }`,
/// `MEMBER_PROFILE_UPDATED`.
async fn update_member(State(state): State<Shared>, Path(agent_id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let (answer, event) = edit_member(&state, agent_id, &bytes).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(StatusCode::OK, answer))
}

/// Route 4 without the socket side, like [`rename_world`].
async fn edit_member(state: &Shared, agent_id: String, bytes: &[u8]) -> ApiResult<(Value, Option<Value>)> {
    let request: Value = parse_json(bytes, "成员资料参数无效", "INVALID_MEMBER_PROFILE")?;
    let known = known_agents(state).await?.contains(&agent_id);
    let (member, changed) = state.db.call(move |conn| profile::update_member(conn, &agent_id, &request, known)).await?;
    let event = changed.then(|| profile::member_event(&member));
    Ok((json!({ "member": member }), event))
}

/// Route 5: `PUT /api/world/members/{agentId}/equipment/{slot}` (`EquipRequest`) → `{ member }`,
/// `MEMBER_PROFILE_UPDATED`.
async fn equip(
    State(state): State<Shared>,
    Path((agent_id, slot)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let (answer, event) = change_equipment(&state, agent_id, slot, Some(&bytes)).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(StatusCode::OK, answer))
}

/// Routes 5 (`body` present) and 6 without the socket side: the answer, and the event to send
/// after a real change (the transaction is committed by then). Equipment moves no money, so it
/// keeps working while the ledger is marked corrupt.
async fn change_equipment(state: &Shared, agent_id: String, slot: String, body: Option<&[u8]>) -> ApiResult<(Value, Option<Value>)> {
    let request: Option<Value> = body.map(|bytes| parse_json(bytes, "装备参数无效", "INVALID_EQUIPMENT")).transpose()?;
    let known = known_agents(state).await?.contains(&agent_id);
    let (member, changed) = state
        .db
        .call(move |conn| match &request {
            Some(request) => super::equip::equip(conn, &agent_id, &slot, request, known),
            None => super::equip::unequip(conn, &agent_id, &slot, known),
        })
        .await?;
    let event = changed.then(|| profile::member_event(&member));
    Ok((json!({ "member": member }), event))
}

/// Route 6: `DELETE /api/world/members/{agentId}/equipment/{slot}` → `{ member }`,
/// `MEMBER_PROFILE_UPDATED` when something changed.
async fn unequip(State(state): State<Shared>, Path((agent_id, slot)): Path<(String, String)>) -> ApiResult<Response> {
    let (answer, event) = change_equipment(&state, agent_id, slot, None).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(StatusCode::OK, answer))
}

/// Route 7: `GET /api/world/ledger?agentId=&account=&before=&limit=` → `LedgerPage`.
async fn ledger(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    super::ensure_ledger_ok()?;
    let query = super::ledger::LedgerQuery::parse(&query)?;
    let page = state.db.call(move |conn| super::ledger::page(conn, &query)).await?;
    Ok(crate::server::json_response(axum::http::StatusCode::OK, page))
}

/// Route 8: `POST /api/world/purchases` (`PurchaseRequest`) → `PurchaseResponse`, `LEDGER_APPENDED`
/// unless it repeats an earlier request.
/// 503 `WORLD_LEDGER_CORRUPT` while the ledger is: no money moves then. `LEDGER_APPENDED` (with
/// the item as `acquired`) is sent by the event forwarder once the purchase is committed.
async fn purchase(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    super::ensure_ledger_ok()?;
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: Value = parse_json(&bytes, "购买参数无效", "INVALID_PURCHASE")?;
    let known = known_agents(&state).await?;
    let answer = state.db.call(move |conn| super::purchase::purchase(conn, &request, &known)).await?;
    Ok(json_response(StatusCode::OK, answer))
}

/// Route 9: `PUT /api/world/layout/placements/{ownedId}` (`PlaceFurnitureRequest`) → `{ layout }`,
/// `WORLD_LAYOUT_UPDATED`.
async fn place(State(state): State<Shared>, Path(owned_id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = layout_request(&headers, body).await?;
    change_layout(&state, move |conn| super::layout::place(conn, &owned_id, &request)).await
}

/// Route 10: `DELETE /api/world/layout/placements/{ownedId}?revision=<n>` → `{ layout }`,
/// `WORLD_LAYOUT_UPDATED` when the piece stood.
async fn put_away(
    State(state): State<Shared>,
    Path(owned_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let seen = super::layout::query_revision(&query)?;
    change_layout(&state, move |conn| super::layout::put_away(conn, &owned_id, seen)).await
}

/// Route 11: `PUT /api/world/layout/decor/{slot}` (`ChooseDecorRequest`) → `{ layout }`, `WORLD_LAYOUT_UPDATED`.
async fn choose_decor(State(state): State<Shared>, Path(slot): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = layout_request(&headers, body).await?;
    change_layout(&state, move |conn| super::layout::choose_decor(conn, &slot, &request)).await
}

/// Route 12: `DELETE /api/world/layout/decor/{slot}?revision=<n>` → `{ layout }`,
/// `WORLD_LAYOUT_UPDATED` when a decor was in use there.
async fn clear_decor(
    State(state): State<Shared>,
    Path(slot): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let seen = super::layout::query_revision(&query)?;
    change_layout(&state, move |conn| super::layout::clear_decor(conn, &slot, seen)).await
}

/// Route 13: `PUT /api/world/milestones/seen` (`MarkMilestonesSeenRequest`) → `{ milestonesSeen }`.
/// It moves no money and sends no event; another open window learns of it with its next snapshot.
async fn mark_milestones_seen(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let request: Value = parse_json(&bytes, "看过的里程碑参数无效", "INVALID_MILESTONES_SEEN")?;
    let seen = state.db.call(move |conn| super::milestones::mark_seen(conn, &request)).await?;
    Ok(json_response(StatusCode::OK, json!({ "milestonesSeen": seen })))
}

async fn layout_request(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    parse_json(&bytes, "布置参数无效", "INVALID_LAYOUT")
}

/// Runs one change of the layout and answers `{ layout }`; the event goes out only after a real
/// change, once the transaction is committed. The layout moves no money, so these routes keep
/// working while the ledger is marked corrupt.
async fn change_layout<F>(state: &Shared, change: F) -> ApiResult<Response>
where
    F: FnOnce(&mut Connection) -> ApiResult<(Value, bool)> + Send + 'static,
{
    let (layout, changed) = state.db.call(change).await?;
    if changed {
        state.hub.broadcast(&super::layout::event(&layout));
    }
    Ok(json_response(StatusCode::OK, json!({ "layout": layout })))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use super::*;
    use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server, skills, util};

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the corrupt-flag test out
    async fn every_world_route_is_served() {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        super::super::open_money_for_test();
        let data = util::test_dir("world-routes");
        let hub = Arc::new(server::Hub::default());
        let state = Arc::new(server::AppState {
            access: crate::access::Access::new(0, false),
            db: db::Db::start(db::open_database(&data).unwrap().conn),
            secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
            pty: pty::PtyManager::new(server::pty_events(hub.clone())),
            hub,
            installs: install::Installs::default(),
            home: data.clone(),
            data_dir: data.clone(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: orchestrator::Orchestrator::default(),
            quotas: quota::Tracker::load(&data),
            skills: skills::Library::open(&data),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        });
        let app = routes(Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let body = || r#"{"x":1}"#;
        // No route answers 501 any more: a request without the fields each needs is refused by the route itself.
        let calls = [
            (client.put(format!("{base}/api/world/members/codex/equipment/top")).body(body()), 400, "INVALID_EQUIPMENT"),
            (client.delete(format!("{base}/api/world/members/codex/equipment/top")), 404, "MEMBER_NOT_FOUND"),
            (client.post(format!("{base}/api/world/purchases")).body(body()), 400, "INVALID_PURCHASE"),
            (client.put(format!("{base}/api/world/milestones/seen")).body(body()), 400, "INVALID_MILESTONES_SEEN"),
        ];
        for (call, status, code) in calls {
            let response = call.header("content-type", "application/json").send().await.unwrap();
            let url = response.url().to_string();
            assert_eq!(response.status().as_u16(), status, "{url}");
            let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(answer["code"], code, "{url}");
        }
        // Route 3 (W7): the built-in catalog.
        let response = client.get(format!("{base}/api/world/catalog")).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(&answer, super::super::catalog::catalog());
        server.abort();
        state.db.close();
    }

    // The page can be read while another process (the MCP one) is writing.
    #[test]
    fn the_snapshot_is_read_while_another_connection_writes() {
        let dir = util::test_dir("world-read-locked");
        let mut conn = db::open_database(&dir).unwrap().conn;
        let holder = db::open_database(&dir).unwrap().conn;
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        let read = snapshot(&mut conn, &[]);
        assert!(read.is_ok(), "{:?}", read.err().map(|e| e.message));
    }

    /// A state whose agent list is `cli` (scanned CLIs), with no custom agents.
    fn profile_state(data: &std::path::Path, cli: Vec<Value>) -> Shared {
        let hub = Arc::new(server::Hub::default());
        Arc::new(server::AppState {
            access: crate::access::Access::new(0, false),
            db: db::Db::start(db::open_database(data).unwrap().conn),
            secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
            pty: pty::PtyManager::new(server::pty_events(hub.clone())),
            hub,
            installs: install::Installs::default(),
            home: data.to_path_buf(),
            data_dir: data.to_path_buf(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: RwLock::new(cli),
            first_installed_cli: "codex".into(),
            orchestrator: orchestrator::Orchestrator::default(),
            quotas: quota::Tracker::load(data),
            skills: skills::Library::open(data),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        })
    }

    fn cli(id: &str, installed: bool) -> Value {
        json!({ "id": id, "name": id, "displayName": id.to_uppercase(), "installed": installed })
    }

    /// What `GET /api/world` answers while the ledger is healthy.
    async fn read_snapshot(state: &Shared) -> Value {
        let known = known_agents(state).await.unwrap();
        state.db.call(move |conn| snapshot(conn, &known)).await.unwrap()
    }

    fn code(result: ApiResult<(Value, Option<Value>)>) -> (u16, &'static str) {
        let error = result.expect_err("refused");
        (error.status.as_u16(), error.code.unwrap_or_default())
    }

    #[tokio::test]
    async fn the_profile_routes_answer_over_http() {
        let data = util::test_dir("world-profile-routes");
        let state = profile_state(&data, vec![cli("codex", true), cli("gemini", false)]);
        let app = routes(Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let send = |request: reqwest::RequestBuilder| async move {
            let response = request.header("content-type", "application/json").send().await.unwrap();
            let status = response.status().as_u16();
            assert!(response.headers()["content-type"].to_str().unwrap().contains("application/json"));
            (status, serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap())
        };

        // GET /api/world is read through its own function: the handler adds only the corrupt-ledger
        // gate, a process-wide flag; the handler itself, with that gate, is exercised under
        // `CORRUPT_FLAG_TEST_LOCK` by the ledger route test below. This test reads no flag.
        let snapshot = read_snapshot(&state).await;
        assert_eq!(snapshot["layout"], json!({ "level": 0, "placements": [], "decor": {}, "revision": 0 }));
        assert_eq!(snapshot["quarantined"], 0);
        assert_eq!((snapshot["milestones"].clone(), snapshot["memberStats"].clone()), (json!([]), json!({})));
        assert_eq!(snapshot["milestonesSeen"], Value::Null, "nobody has looked yet");
        assert_eq!(snapshot["world"]["displayName"], "我的办公室");
        assert_eq!(snapshot["world"]["revision"], 1);
        assert!(snapshot["world"]["economyStartedAt"].as_i64().unwrap() > 0);
        let default = |id: &str| {
            json!({
                "agentId": id, "displayName": null, "characterKey": null, "tonePreset": "default", "toneText": "",
                "catchphrase": "", "pinnedBadge": null, "habit": "", "equipment": {}, "revision": 0, "updatedAt": null, "known": true,
            })
        };
        assert_eq!(snapshot["members"], json!([default("codex"), default("gemini")]), "every member of the agent list");
        assert_eq!(snapshot["balances"], json!({ "treasury": 0, "members": {} }));
        assert_eq!(snapshot["inventory"], json!([]));
        assert_eq!(snapshot["ledgerHead"], 0);
        assert!(snapshot["catalogVersion"].is_string());
        let keys: Vec<&String> = snapshot.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "world",
                "members",
                "balances",
                "inventory",
                "catalogVersion",
                "ledgerHead",
                "layout",
                "quarantined",
                "milestones",
                "memberStats",
                "milestonesSeen"
            ]
        );

        let (status, answer) =
            send(client.patch(format!("{base}/api/world/profile")).body(r#"{"displayName":" 新办公室 ","revision":1}"#)).await;
        assert_eq!(
            (status, answer["world"]["displayName"].as_str(), answer["world"]["revision"].as_i64()),
            (200, Some("新办公室"), Some(2))
        );
        let (status, answer) = send(client.patch(format!("{base}/api/world/profile")).body(r#"{"displayName":"x","revision":1}"#)).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("REVISION_CONFLICT")));
        for body in ["{", r#"{"displayName":""}"#, "", "[1]"] {
            let (status, answer) = send(client.patch(format!("{base}/api/world/profile")).body(body)).await;
            assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_WORLD_PROFILE")), "{body:?}");
        }

        let (status, answer) =
            send(client.patch(format!("{base}/api/world/members/codex")).body(r#"{"displayName":"小码","toneText":"简短"}"#)).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!((answer["member"]["displayName"].as_str(), answer["member"]["revision"].as_i64()), (Some("小码"), Some(1)));
        let (status, answer) =
            send(client.patch(format!("{base}/api/world/members/codex")).body(r#"{"catchphrase":"a","revision":0}"#)).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("REVISION_CONFLICT")));
        let (status, answer) = send(client.patch(format!("{base}/api/world/members/nobody")).body("{}")).await;
        assert_eq!((status, answer["code"].as_str()), (404, Some("MEMBER_NOT_FOUND")));
        for body in ["{", r#"{"tonePreset":"loud"}"#, r#"{"characterKey":"character.none"}"#] {
            let (status, answer) = send(client.patch(format!("{base}/api/world/members/codex")).body(body)).await;
            assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_MEMBER_PROFILE")), "{body}");
        }
        let (status, answer) = send(client.patch(format!("{base}/api/world/members/a%20b")).body("{}")).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_MEMBER_PROFILE")));

        let snapshot = read_snapshot(&state).await;
        assert_eq!(snapshot["world"]["displayName"], "新办公室");
        assert_eq!(snapshot["members"][0]["displayName"], "小码");
        assert_eq!(snapshot["members"][0]["toneText"], "简短");
        server.abort();
        state.db.close();
    }

    #[tokio::test]
    async fn events_are_sent_once_per_real_change_with_the_new_profile() {
        let data = util::test_dir("world-profile-events");
        let state = profile_state(&data, vec![cli("codex", true)]);

        let (answer, event) = rename_world(&state, r#"{"displayName":"总部"}"#.as_bytes()).await.unwrap();
        let event = event.expect("a rename sends WORLD_PROFILE_UPDATED");
        assert_eq!(event, json!({ "type": "WORLD_PROFILE_UPDATED", "world": answer["world"] }));
        assert_eq!(event["world"]["revision"], 2);
        let (again, event) = rename_world(&state, r#"{"displayName":" 总部 "}"#.as_bytes()).await.unwrap();
        assert_eq!((again, event), (answer, None), "the same name: no event, revision kept");
        assert_eq!(code(rename_world(&state, r#"{"displayName":"别处","revision":1}"#.as_bytes()).await), (409, "REVISION_CONFLICT"));
        assert_eq!(code(rename_world(&state, r#"{"displayName":"a\u0007"}"#.as_bytes()).await), (400, "INVALID_WORLD_PROFILE"));

        let mut sent = Vec::new();
        for body in [
            r#"{"tonePreset":"humorous"}"#,
            r#"{"tonePreset":"humorous"}"#,
            r#"{}"#,
            r#"{"catchphrase":"走起","revision":1}"#,
            r#"{"catchphrase":" 走起 ","revision":2}"#,
            r#"{"displayName":null}"#,
        ] {
            let (answer, event) = edit_member(&state, "codex".into(), body.as_bytes()).await.unwrap();
            if let Some(event) = event {
                assert_eq!(event, json!({ "type": "MEMBER_PROFILE_UPDATED", "member": answer["member"] }));
                sent.push(event["member"]["revision"].as_i64().unwrap());
            }
        }
        assert_eq!(sent, [1, 2], "two of six requests changed something");
        assert_eq!(
            code(edit_member(&state, "codex".into(), r#"{"catchphrase":"x","revision":1}"#.as_bytes()).await),
            (409, "REVISION_CONFLICT")
        );
        assert_eq!(code(edit_member(&state, "ghost".into(), r#"{"catchphrase":"x"}"#.as_bytes()).await), (404, "MEMBER_NOT_FOUND"));
        state.db.close();
    }

    #[tokio::test]
    async fn an_uninstalled_member_keeps_its_profile_and_stays_editable() {
        let data = util::test_dir("world-profile-uninstalled");
        let state = profile_state(&data, vec![cli("codex", true), cli("claude", true)]);
        edit_member(&state, "codex".into(), r#"{"displayName":"老码"}"#.as_bytes()).await.unwrap();

        // Both members leave the agent list; only codex has a profile.
        state.cli_store.write().unwrap().clear();
        assert!(known_agents(&state).await.unwrap().is_empty());
        let snapshot = read_snapshot(&state).await;
        let members = snapshot["members"].as_array().unwrap();
        assert_eq!(members.len(), 1, "{members:?}");
        assert_eq!((members[0]["agentId"].as_str(), members[0]["known"].as_bool()), (Some("codex"), Some(false)));
        assert_eq!(members[0]["displayName"], "老码");

        let (answer, event) = edit_member(&state, "codex".into(), r#"{"catchphrase":"还在"}"#.as_bytes()).await.unwrap();
        assert_eq!((answer["member"]["known"].as_bool(), answer["member"]["revision"].as_i64()), (Some(false), Some(2)));
        assert!(event.is_some());
        assert_eq!(code(edit_member(&state, "claude".into(), r#"{"catchphrase":"x"}"#.as_bytes()).await), (404, "MEMBER_NOT_FOUND"));
        state.db.close();
    }

    /// Routes 1 and 7 over HTTP through their handlers: the snapshot's ledger part, pages, query
    /// errors, and 503 while the ledger is corrupt (the profile routes keep working).
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the other corrupt-flag users out
    async fn the_ledger_route_pages_checks_its_query_and_stops_on_a_corrupt_ledger() {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        super::super::open_money_for_test();
        let data = util::test_dir("world-routes-ledger");
        let state = profile_state(&data, vec![cli("codex", true)]);
        let app = routes(Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let fetch = |path: String| {
            let request = client.get(format!("{base}{path}"));
            async move {
                let response = request.send().await.unwrap();
                let status = response.status().as_u16();
                (status, serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap())
            }
        };
        let get = |query: &str| fetch(format!("/api/world/ledger{query}"));

        assert_eq!(get("").await, (200, json!({ "entries": [], "nextBefore": null })));
        state
            .db
            .call(|conn| {
                for (i, agent) in ["codex", "claude", "codex"].into_iter().enumerate() {
                    conn.execute(
                        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
                         VALUES (?, 'salary', ?, 100, 90, 10, 'r', 't', 1, 0, 1, 1, 10)",
                        rusqlite::params![format!("salary:r:{i}"), agent],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let (status, page) = get("?limit=2").await;
        assert_eq!((status, page["nextBefore"].clone()), (200, json!(2)));
        assert_eq!(page["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![3, 2]);
        let (_, page) = get("?limit=2&before=2").await;
        assert_eq!((page["entries"][0]["id"].as_i64(), page["nextBefore"].clone()), (Some(1), Value::Null));
        let (_, page) = get("?agentId=claude").await;
        assert_eq!(page["entries"].as_array().unwrap().len(), 1);
        assert_eq!(page["entries"][0]["salary"]["runId"], "r");
        let (_, page) = get("?account=treasury&limit=200").await;
        assert_eq!(page["entries"].as_array().unwrap().len(), 3);
        for bad in [
            "?before=x",
            "?before=0",
            "?limit=0",
            "?limit=201",
            "?limit=1.5",
            "?agentId=a%20b",
            "?account=codex",
            "?agentId=codex&account=treasury",
        ] {
            let (status, answer) = get(bad).await;
            assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_LEDGER_QUERY")), "{bad}");
        }

        // The snapshot through its handler: the ledger part follows the profile part.
        let (status, snapshot) = fetch("/api/world".into()).await;
        assert_eq!(status, 200, "{snapshot}");
        let keys: Vec<&String> = snapshot.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "world",
                "members",
                "balances",
                "inventory",
                "catalogVersion",
                "ledgerHead",
                "layout",
                "quarantined",
                "milestones",
                "memberStats",
                "milestonesSeen"
            ]
        );
        assert_eq!(snapshot["balances"], json!({ "treasury": 30, "members": { "codex": 180, "claude": 90 } }));
        assert_eq!((snapshot["inventory"].clone(), snapshot["ledgerHead"].clone()), (json!([]), json!(3)));
        assert_eq!(snapshot["catalogVersion"], super::super::catalog::catalog()["version"]);

        // A hand-edited ledger that sums below zero: routes 1 and 7 answer 503 after start-up.
        let startup = state
            .db
            .call(|conn| {
                conn.execute_batch(
                    "DROP TRIGGER world_ledger_post;
                     INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                     VALUES ('purchase:x', 'purchase', NULL, 500, 0, -500, 'i', '{}', 1);",
                )?;
                super::super::startup(conn)
            })
            .await
            .unwrap();
        assert!(matches!(startup.balances, super::super::ledger::Reconciled::Corrupt { .. }));
        for path in ["/api/world/ledger", "/api/world"] {
            let (status, answer) = fetch(path.into()).await;
            assert_eq!((status, answer["code"].as_str()), (503, Some("WORLD_LEDGER_CORRUPT")), "{path}");
        }
        // The profile routes and the catalog keep working (only GET /api/world declares 503).
        let response =
            client.patch(format!("{base}/api/world/profile")).header("content-type", "application/json").body(r#"{"displayName":"还在"}"#);
        assert_eq!(response.send().await.unwrap().status().as_u16(), 200);
        let response = client
            .patch(format!("{base}/api/world/members/codex"))
            .header("content-type", "application/json")
            .body(r#"{"catchphrase":"在"}"#);
        assert_eq!(response.send().await.unwrap().status().as_u16(), 200);
        assert_eq!(fetch("/api/world/catalog".into()).await.0, 200);
        // No money moves while the ledger is corrupt; equipment (no money) still answers.
        let response = client
            .post(format!("{base}/api/world/purchases"))
            .header("content-type", "application/json")
            .body(r#"{"itemId":"apparel.desk.duck-yellow","payer":{"kind":"member","agentId":"codex"},"requestId":"req-corrupt-1"}"#);
        let response = response.send().await.unwrap();
        assert_eq!(response.status().as_u16(), 503);
        let answer: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(answer["code"], "WORLD_LEDGER_CORRUPT");
        let response = client.delete(format!("{base}/api/world/members/codex/equipment/top")).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200);

        let mut healthy = util::test_conn("world-routes-ledger-healthy");
        super::super::startup(&mut healthy).unwrap();
        assert!(!super::super::ledger_corrupt());
        server.abort();
        state.db.close();
    }

    /// A member list goes out: the available members in it are counted, and the milestone is stored
    /// by the watch without anyone asking. Members that are not installed do not count.
    #[tokio::test]
    async fn an_announced_member_list_reaches_the_team_milestones() {
        let hub = server::Hub::default();
        let mut sizes = hub.watch_team();
        hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": [{ "installed": true }, { "installed": false }, {}] }));
        hub.broadcast(&json!({ "type": "SKILLS_UPDATED", "agents": [{ "installed": true }] }));
        assert_eq!((sizes.try_recv().ok(), sizes.try_recv().ok()), (Some(1), None));

        let data = util::test_dir("world-routes-team");
        let state = profile_state(&data, vec![]);
        super::super::events::watch_team(&state);
        let announce = |available: usize, missing: usize| {
            let agent = |i: usize| json!({ "id": format!("a{i}"), "installed": i < available });
            let agents: Vec<Value> = (0..available + missing).map(agent).collect();
            state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": [] }));
        };
        let stored = || async {
            let read = |conn: &mut Connection| Ok(super::super::milestones::snapshot_fields(conn)?["milestones"].clone());
            let milestones = state.db.call(read).await.unwrap();
            milestones.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        // Lists are handled in order, so once the last one's milestone is stored the others were seen too.
        announce(4, 9);
        announce(5, 9);
        let wait = async {
            while stored().await.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), wait).await.expect("five available members are a team");
        assert_eq!(stored().await, ["team-5"], "and not twelve: the others are not installed");
        state.db.close();
    }

    /// Routes 9 to 12 over HTTP, with the events they send: one per real change, carrying the same
    /// layout as the answer, none for a repeated or refused request.
    #[tokio::test]
    async fn layout_routes_answer_the_layout_and_send_one_event_per_change() {
        let data = util::test_dir("world-routes-layout");
        let state = profile_state(&data, vec![cli("codex", true)]);
        state
            .db
            .call(|conn| {
                conn.execute_batch(
                    "DROP TRIGGER world_ledger_post;
                     INSERT INTO world_ledger (id, entry_key, kind, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                     VALUES (1, 'purchase:a', 'purchase', 100, 0, -100, 'furniture.books', '{}', 1),
                            (2, 'purchase:b', 'purchase', 100, 0, -100, 'decor.floor.wood', '{}', 1);
                     INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
                     VALUES ('own_0000000000000001', 'furniture.books', 'treasury', 1, 1),
                            ('own_0000000000000002', 'decor.floor.wood', 'treasury', 2, 1);",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let mut sent = state.hub.tap_for_test();
        let app = routes(Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}/api/world/layout", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let (piece, floor) = (format!("{base}/placements/own_0000000000000001"), format!("{base}/decor/floor"));
        let there = r#"{"col":0,"row":10,"rotation":0,"revision":0}"#;
        let oak = r#"{"ownedId":"own_0000000000000002","revision":1}"#;
        // (request, status, code, revision of the event it sends)
        let calls = [
            (client.put(&piece).body(there), 200, None, Some(1)),
            (client.put(&piece).body(there), 200, None, None),
            (client.put(&piece).body(r#"{"col":1,"row":10,"rotation":0,"revision":0}"#), 409, Some("LAYOUT_CONFLICT"), None),
            (client.put(&piece).body("{not json"), 400, Some("INVALID_LAYOUT"), None),
            (client.put(&floor).body(r#"{"ownedId":"own_0000000000000002"}"#), 400, Some("INVALID_LAYOUT"), None),
            (client.put(&floor).body(r#"{"ownedId":"own_0000000000000002","revision":0}"#), 409, Some("LAYOUT_CONFLICT"), None),
            (client.put(&floor).body(oak), 200, None, Some(2)),
            (client.put(&floor).body(oak), 200, None, None),
            (client.put(&floor).body("{not json"), 400, Some("INVALID_LAYOUT"), None),
            (client.delete(&floor), 400, Some("INVALID_LAYOUT"), None),
            (client.delete(format!("{floor}?revision=-1")), 400, Some("INVALID_LAYOUT"), None),
            (client.delete(format!("{floor}?revision=1")), 409, Some("LAYOUT_CONFLICT"), None),
            (client.delete(format!("{floor}?revision=2")), 200, None, Some(3)),
            (client.delete(format!("{floor}?revision=2")), 200, None, None),
            (client.delete(&piece), 400, Some("INVALID_LAYOUT"), None),
            (client.delete(format!("{piece}?revision=abc")), 400, Some("INVALID_LAYOUT"), None),
            (client.delete(format!("{piece}?revision=2")), 409, Some("LAYOUT_CONFLICT"), None),
            (client.delete(format!("{piece}?revision=3")), 200, None, Some(4)),
            (client.delete(format!("{piece}?revision=3")), 200, None, None),
        ];
        for (i, (call, status, code, event)) in calls.into_iter().enumerate() {
            let response = call.header("content-type", "application/json").send().await.unwrap();
            assert_eq!(response.status().as_u16(), status, "call {i}");
            let answer: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(answer["code"].as_str(), code, "call {i}");
            // The handler broadcasts before it answers, so the queue is complete here.
            let events: Vec<Value> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
            match event {
                Some(revision) => {
                    assert_eq!(answer["layout"]["revision"], revision, "call {i}");
                    assert_eq!(events, [json!({ "type": "WORLD_LAYOUT_UPDATED", "layout": answer["layout"] })], "call {i}");
                }
                None => assert!(events.is_empty(), "call {i}: {events:?}"),
            }
        }
        server.abort();
        state.db.close();
    }

    /// Routes 8, 5 and 6 over HTTP: a purchase, its replay, equipping it, the snapshot.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the corrupt-flag test out
    async fn purchases_and_equipment_answer_over_http() {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        super::super::open_money_for_test();
        let data = util::test_dir("world-routes-purchase");
        let state = profile_state(&data, vec![cli("codex", true), cli("claude", true)]);
        state
            .db
            .call(|conn| {
                conn.execute(
                    "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
                     VALUES ('salary:r:t', 'salary', 'codex', 300, 270, 30, 'r', 't', 3, 0, 3, 1, 10)",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let app = routes(Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let send = |request: reqwest::RequestBuilder| async move {
            let response = request.header("content-type", "application/json").send().await.unwrap();
            let status = response.status().as_u16();
            (status, serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap())
        };
        let buy = r#"{"itemId":"apparel.top.shirt-red","payer":{"kind":"member","agentId":"codex"},"requestId":"req-http-0001"}"#;
        let (status, first) = send(client.post(format!("{base}/api/world/purchases")).body(buy)).await;
        assert_eq!(status, 200, "{first}");
        assert_eq!(
            (first["duplicate"].clone(), first["balances"].clone()),
            (json!(false), json!({ "treasury": 30, "members": { "codex": 150 } }))
        );
        let (status, replay) = send(client.post(format!("{base}/api/world/purchases")).body(buy)).await;
        assert_eq!((status, replay["duplicate"].clone(), replay["entry"].clone()), (200, json!(true), first["entry"].clone()));
        let (status, answer) = send(client.post(format!("{base}/api/world/purchases")).body("{not json")).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_PURCHASE")));

        let owned = first["owned"]["id"].as_str().unwrap();
        let (status, put) =
            send(client.put(format!("{base}/api/world/members/codex/equipment/top")).body(format!(r#"{{"ownedId":"{owned}"}}"#))).await;
        assert_eq!((status, put["member"]["equipment"]["top"]["ownedId"].as_str()), (200, Some(owned)));
        let (status, answer) = send(client.put(format!("{base}/api/world/members/codex/equipment/top")).body("{not json")).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_EQUIPMENT")));
        let (status, snapshot) = send(client.get(format!("{base}/api/world"))).await;
        assert_eq!(status, 200);
        assert_eq!(snapshot["members"][0]["equipment"], put["member"]["equipment"]);
        assert_eq!(snapshot["inventory"], json!([first["owned"]]));
        assert_eq!(snapshot["ledgerHead"], first["entry"]["id"]);
        let (status, emptied) = send(client.delete(format!("{base}/api/world/members/codex/equipment/top"))).await;
        assert_eq!((status, emptied["member"]["equipment"].clone()), (200, json!({})));

        // The events the routes hand back are sent only for real changes.
        let (_, event) = change_equipment(&state, "codex".into(), "top".into(), None).await.unwrap();
        assert!(event.is_none(), "emptying an empty slot sends nothing");
        let body = format!(r#"{{"ownedId":"{owned}"}}"#);
        let (answer, event) = change_equipment(&state, "codex".into(), "top".into(), Some(body.as_bytes())).await.unwrap();
        assert_eq!(event, Some(json!({ "type": "MEMBER_PROFILE_UPDATED", "member": answer["member"] })));

        // Fail closed: a start-up check that cannot run (another connection holds the write lock)
        // shuts purchases until a check succeeds; equipment, which moves no money, keeps working.
        let holder = db::open_database(&data).unwrap().conn;
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        let failed = state
            .db
            .call(|conn| {
                conn.busy_timeout(std::time::Duration::from_millis(50))?;
                let result = super::super::startup(conn).map(|_| ());
                conn.busy_timeout(std::time::Duration::from_secs(5))?;
                Ok(result)
            })
            .await
            .unwrap();
        assert!(failed.is_err());
        let before = state.db.call(|conn| Ok((super::super::ledger::balances(conn)?, super::super::ledger::head(conn)?))).await.unwrap();
        let other = r#"{"itemId":"apparel.desk.duck-yellow","payer":{"kind":"member","agentId":"codex"},"requestId":"req-http-0002"}"#;
        let (status, answer) = send(client.post(format!("{base}/api/world/purchases")).body(other)).await;
        assert_eq!((status, answer["code"].as_str()), (503, Some("WORLD_LEDGER_CORRUPT")));
        holder.execute_batch("ROLLBACK").unwrap();
        let (status, _) = send(client.delete(format!("{base}/api/world/members/codex/equipment/top"))).await;
        assert_eq!(status, 200, "equipment is not shut");
        let after = state.db.call(|conn| Ok((super::super::ledger::balances(conn)?, super::super::ledger::head(conn)?))).await.unwrap();
        assert_eq!(after, before, "nothing was charged");
        state.db.call(|conn| super::super::startup(conn).map(|_| ())).await.unwrap();
        let (status, answer) = send(client.post(format!("{base}/api/world/purchases")).body(other)).await;
        assert_eq!((status, answer["duplicate"].clone()), (200, json!(false)), "open again after a check succeeded");
        server.abort();
        state.db.close();
    }
}
