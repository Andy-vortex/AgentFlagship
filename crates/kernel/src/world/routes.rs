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
    let _ = state;
    Err(ApiError::not_implemented())
}

/// Route 2: `PATCH /api/world/profile` (`UpdateWorldProfileRequest`) → `{ world }`, `WORLD_PROFILE_UPDATED`.
async fn update_world_profile(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let _ = (state, headers, body);
    Err(ApiError::not_implemented())
}

/// Route 3: `GET /api/world/catalog` → `WorldCatalog`.
async fn catalog(State(state): State<Shared>) -> ApiResult<Response> {
    let _ = state;
    Ok(super::catalog::response())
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
            client.get(format!("{base}/api/world")),
            client.patch(format!("{base}/api/world/profile")).body(body()),
            client.patch(format!("{base}/api/world/members/codex")).body(body()),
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
}
