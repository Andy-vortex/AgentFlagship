//! The eight /api/world routes. One line per route below; each block of the world work replaces
//! only the body of its own handler. Until then a handler answers 501 `NOT_IMPLEMENTED`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::profile;
use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/world", get(world))
        .route("/api/world/profile", patch(update_world_profile))
        .route("/api/world/catalog", get(catalog))
        .route("/api/world/members/{agentId}", patch(update_member))
        .route("/api/world/members/{agentId}/equipment/{slot}", put(equip).delete(unequip))
        .route("/api/world/ledger", get(ledger))
        .route("/api/world/purchases", post(purchase))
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
    let tx = conn.transaction()?;
    let world = profile::world_profile(&tx)?;
    let members = profile::member_profiles(&tx, known)?;
    let (balances, inventory, ledger_head) = snapshot_ledger(&tx)?;
    tx.commit()?;
    Ok(json!({
        "world": world,
        "members": members,
        "balances": balances,
        "inventory": inventory,
        "catalogVersion": super::catalog::catalog()["version"],
        "ledgerHead": ledger_head,
    }))
}

/// The ledger part of the snapshot: `balances`, `inventory` and `ledgerHead`. Owned by the ledger
/// block, which replaces this function; until then the balances are the stored ones and the other
/// two are those of an empty ledger (nothing writes ledger entries or owned items yet).
fn snapshot_ledger(conn: &Connection) -> ApiResult<(Value, Value, i64)> {
    Ok((super::ledger::balances(conn)?, json!([]), 0))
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
    let _ = (state, agent_id, slot, headers, body);
    Err(ApiError::not_implemented())
}

/// Route 6: `DELETE /api/world/members/{agentId}/equipment/{slot}` → `{ member }`,
/// `MEMBER_PROFILE_UPDATED` when something changed.
async fn unequip(State(state): State<Shared>, Path((agent_id, slot)): Path<(String, String)>) -> ApiResult<Response> {
    let _ = (state, agent_id, slot);
    Err(ApiError::not_implemented())
}

/// Route 7: `GET /api/world/ledger?agentId=&account=&before=&limit=` → `LedgerPage`.
async fn ledger(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let _ = (state, query);
    Err(ApiError::not_implemented())
}

/// Route 8: `POST /api/world/purchases` (`PurchaseRequest`) → `PurchaseResponse`, `LEDGER_APPENDED`
/// unless it repeats an earlier request.
async fn purchase(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let _ = (state, headers, body);
    Err(ApiError::not_implemented())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use super::*;
    use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server, skills, util};

    #[tokio::test]
    async fn every_world_route_answers_not_implemented_for_now() {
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
        let calls = [
            client.put(format!("{base}/api/world/members/codex/equipment/top")).body(body()),
            client.delete(format!("{base}/api/world/members/codex/equipment/top")),
            client.get(format!("{base}/api/world/ledger?limit=5")),
            client.post(format!("{base}/api/world/purchases")).body(body()),
        ];
        for call in calls {
            let response = call.header("content-type", "application/json").send().await.unwrap();
            let url = response.url().to_string();
            assert_eq!(response.status().as_u16(), 501, "{url}");
            let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(answer["code"], "NOT_IMPLEMENTED", "{url}");
        }
        // Route 3 (W7): the built-in catalog.
        let response = client.get(format!("{base}/api/world/catalog")).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(&answer, super::super::catalog::catalog());
        server.abort();
        state.db.close();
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
        // gate, a process-wide flag that the start-up test turns on for a moment while tests run in
        // parallel.
        let snapshot = read_snapshot(&state).await;
        assert_eq!(snapshot["world"]["displayName"], "我的办公室");
        assert_eq!(snapshot["world"]["revision"], 1);
        assert!(snapshot["world"]["economyStartedAt"].as_i64().unwrap() > 0);
        let default = |id: &str| {
            json!({
                "agentId": id, "displayName": null, "characterKey": null, "tonePreset": "default", "toneText": "",
                "catchphrase": "", "equipment": {}, "revision": 0, "updatedAt": null, "known": true,
            })
        };
        assert_eq!(snapshot["members"], json!([default("codex"), default("gemini")]), "every member of the agent list");
        assert_eq!(snapshot["balances"], json!({ "treasury": 0, "members": {} }));
        assert_eq!(snapshot["inventory"], json!([]));
        assert_eq!(snapshot["ledgerHead"], 0);
        assert!(snapshot["catalogVersion"].is_string());
        let keys: Vec<&String> = snapshot.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["world", "members", "balances", "inventory", "catalogVersion", "ledgerHead"]);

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
}
