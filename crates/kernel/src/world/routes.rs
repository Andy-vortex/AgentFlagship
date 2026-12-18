//! The eight /api/world routes. One line per route below; each block of the world work replaces
//! only the body of its own handler. Until then a handler answers 501 `NOT_IMPLEMENTED`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, patch, post, put};

use crate::error::{ApiError, ApiResult};
use crate::server::Shared;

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

/// Route 1: `GET /api/world` → `WorldSnapshot`.
async fn world(State(state): State<Shared>) -> ApiResult<Response> {
    super::ensure_ledger_ok()?;
    let snapshot = state
        .db
        .call(|conn| {
            let mut snapshot = serde_json::Map::new();
            snapshot.insert("world".into(), super::profile::world_profile(conn)?);
            // `balances`, `inventory`, `catalogVersion`, `ledgerHead`, read in the same job.
            snapshot.extend(super::ledger::snapshot_fields(conn)?);
            Ok(serde_json::Value::Object(snapshot))
        })
        .await?;
    Ok(crate::server::json_response(axum::http::StatusCode::OK, snapshot))
}

/// Route 2: `PATCH /api/world/profile` (`UpdateWorldProfileRequest`) → `{ world }`, `WORLD_PROFILE_UPDATED`.
async fn update_world_profile(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let _ = (state, headers, body);
    Err(ApiError::not_implemented())
}

/// Route 3: `GET /api/world/catalog` → `WorldCatalog`.
async fn catalog(State(state): State<Shared>) -> ApiResult<Response> {
    let _ = state;
    Err(ApiError::not_implemented())
}

/// Route 4: `PATCH /api/world/members/{agentId}` (`UpdateMemberProfileRequest`) → `{ member }`,
/// `MEMBER_PROFILE_UPDATED`.
async fn update_member(State(state): State<Shared>, Path(agent_id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let _ = (state, agent_id, headers, body);
    Err(ApiError::not_implemented())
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
    super::ensure_ledger_ok()?;
    let query = super::ledger::LedgerQuery::parse(&query)?;
    let page = state.db.call(move |conn| super::ledger::page(conn, &query)).await?;
    Ok(crate::server::json_response(axum::http::StatusCode::OK, page))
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
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the corrupt-flag test out
    async fn every_world_route_answers_not_implemented_for_now() {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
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
            client.get(format!("{base}/api/world")),
            client.patch(format!("{base}/api/world/profile")).body(body()),
            client.get(format!("{base}/api/world/catalog")),
            client.patch(format!("{base}/api/world/members/codex")).body(body()),
            client.put(format!("{base}/api/world/members/codex/equipment/top")).body(body()),
            client.delete(format!("{base}/api/world/members/codex/equipment/top")),
            client.post(format!("{base}/api/world/purchases")).body(body()),
        ];
        for call in calls {
            let response = call.header("content-type", "application/json").send().await.unwrap();
            let url = response.url().to_string();
            assert_eq!(response.status().as_u16(), 501, "{url}");
            let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(answer["code"], "NOT_IMPLEMENTED", "{url}");
        }
        server.abort();
        state.db.close();
    }

    /// Route 7 over HTTP: pages, query errors, and 503 while the ledger is corrupt.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the other corrupt-flag users out
    async fn the_ledger_route_pages_checks_its_query_and_stops_on_a_corrupt_ledger() {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let data = util::test_dir("world-routes-ledger");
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
        let get = |query: &str| {
            let request = client.get(format!("{base}/api/world/ledger{query}"));
            async move {
                let response = request.send().await.unwrap();
                let status = response.status().as_u16();
                (status, serde_json::from_str::<serde_json::Value>(&response.text().await.unwrap()).unwrap())
            }
        };

        assert_eq!(get("").await, (200, serde_json::json!({ "entries": [], "nextBefore": null })));
        state
            .db
            .call(|conn| {
                for (i, agent) in ["codex", "claude", "codex"].into_iter().enumerate() {
                    conn.execute(
                        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at)
                         VALUES (?, 'salary', ?, 100, 90, 10, 'r', 't', 1, 0, 1, 1)",
                        rusqlite::params![format!("salary:r:{i}"), agent],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let (status, page) = get("?limit=2").await;
        assert_eq!((status, page["nextBefore"].clone()), (200, serde_json::json!(2)));
        assert_eq!(page["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![3, 2]);
        let (_, page) = get("?limit=2&before=2").await;
        assert_eq!((page["entries"][0]["id"].as_i64(), page["nextBefore"].clone()), (Some(1), serde_json::Value::Null));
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

        // A hand-edited ledger that sums below zero: the world routes answer 503 after start-up.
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
            let response = client.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(response.status().as_u16(), 503, "{path}");
            let answer: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
            assert_eq!(answer["code"], "WORLD_LEDGER_CORRUPT", "{path}");
        }
        let mut healthy = util::test_conn("world-routes-ledger-healthy");
        super::super::startup(&mut healthy).unwrap();
        assert!(!super::super::ledger_corrupt());
        server.abort();
        state.db.close();
    }
}
