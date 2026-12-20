//! `/api/local-relays…` (server.ts).

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use serde_json::{Value, json};

use super::{Raw, ccswitch, on_this_machine, openai_v1, snapshot};
use crate::error::{ApiError, ApiResult};
use crate::plan_routes::routing_state;
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, read_body};
use crate::{orchestrator, quota, repo};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/local-relays", get(list))
        .route("/api/local-relays/scan", post(scan))
        .route("/api/local-relays/import", post(import))
        .route("/api/local-relays/cli-override", put(cli_override))
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, value))
}

async fn body_json(headers: &HeaderMap, body: Body) -> ApiResult<Value> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn trimmed(body: &Value, key: &str) -> Option<String> {
    body.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// `AGENTS_UPDATED` and `ROUTING_POLICY_UPDATED`; answers the agents and the pool.
async fn announce_agents_and_routing(state: &Shared) -> ApiResult<(Vec<Value>, Value, Value)> {
    let agents = state.agents(None).await?;
    let (policy, pool) = routing_state(state, None).await?;
    state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": state.cli_store() }));
    state.hub.broadcast(&json!({ "type": "ROUTING_POLICY_UPDATED", "policy": policy, "pool": pool }));
    Ok((agents, policy, pool))
}

async fn list(State(state): State<Shared>) -> ApiResult<Response> {
    let force = !state.relays.has_snapshot();
    ok(snapshot(&state, force).await?)
}

async fn scan(State(state): State<Shared>) -> ApiResult<Response> {
    quota::refresh_cli(&state).await;
    let body = snapshot(&state, true).await?;
    announce_agents_and_routing(&state).await?;
    ok(body)
}

/// `resolveImportPayload`: the provider an import would save, with the key it needs.
async fn import_payload(state: &Shared, body: &Value, relay_id: &str) -> ApiResult<Option<repo::ProviderInput>> {
    let force = !state.relays.has_snapshot();
    snapshot(state, force).await?;
    let raw: Option<Raw> = state.relays.last.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let Some(relay) = raw.and_then(|r| r.relays.into_iter().find(|r| r["id"] == relay_id)) else { return Ok(None) };
    let chosen = trimmed(body, "selectedModel");
    let name = trimmed(body, "providerName");
    let kind = relay["kind"].as_str().unwrap_or_default();
    if kind == "magpie" || kind == "generic-local" {
        let Some(base) = relay["baseUrl"].as_str() else { return Ok(None) };
        if !on_this_machine(base) {
            return Err(ApiError::bad_request(
                super::elsewhere_summary(relay["name"].as_str().unwrap_or("中转"), base),
                "INVALID_LOCAL_RELAY_IMPORT",
            ));
        }
        let models: Vec<String> =
            relay["models"].as_array().into_iter().flatten().filter_map(|m| m["modelId"].as_str().map(str::to_string)).collect();
        let free = regex::Regex::new(r"(?i)(?:^|[:/_\-.])free(?:$|[:/_\-.])").expect("free pattern");
        let selected = chosen.or_else(|| models.iter().find(|m| free.is_match(m)).cloned()).or_else(|| models.first().cloned());
        let key = if kind == "magpie" { state.relays.magpie_key() } else { "local-proxy".to_string() };
        return Ok(Some(repo::ProviderInput {
            id: None,
            name: name.unwrap_or_else(|| relay["name"].as_str().unwrap_or_default().to_string()),
            kind: "openai-compatible".into(),
            base_url: openai_v1(base),
            api_key: key,
            models: Some(models),
            selected_model: selected,
            is_verified: Some(true),
        }));
    }
    let Some(channel_id) = trimmed(body, "channelId").filter(|_| kind == "cc-switch") else { return Ok(None) };
    let granted = state.db.call(|conn| repo::source_grants(conn)).await?.iter().any(|(id, _)| id == "cc-switch");
    if !granted {
        return Ok(None);
    }
    let home = state.home.clone();
    let channel =
        tokio::task::spawn_blocking(move || ccswitch::channel(&home, &channel_id)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    let Some(channel) = channel else { return Ok(None) };
    let Some(base) = channel.base_url.clone() else { return Ok(None) };
    let mut models: Vec<String> = Vec::new();
    for m in channel.models.iter().chain(channel.model_id.iter()).filter(|m| !m.is_empty()) {
        if !models.contains(m) {
            models.push(m.clone());
        }
    }
    let selected = chosen.or_else(|| channel.model_id.clone()).or_else(|| models.first().cloned());
    Ok(Some(repo::ProviderInput {
        id: None,
        name: name.unwrap_or_else(|| format!("CC Switch · {} ({})", channel.name, channel.app_type)),
        kind: channel.protocol.into(),
        base_url: super::normalize_url(&base).unwrap_or(base),
        api_key: channel.api_key.unwrap_or_default(),
        models: Some(models),
        selected_model: selected,
        is_verified: Some(true),
    }))
}

/// Saves a relay (or one CC Switch channel) as a provider, optionally as the manual fallback.
async fn import(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let Some(relay_id) = trimmed(&body, "relayId") else {
        return Err(ApiError::bad_request("缺少本地中转程序 ID", "INVALID_LOCAL_RELAY_IMPORT"));
    };
    let Some(input) = import_payload(&state, &body, &relay_id).await? else {
        return Err(ApiError::not_found("未找到可导入的本地中转通道或端点配置", Some("LOCAL_RELAY_NOT_FOUND")));
    };
    let secrets = state.secrets.clone();
    let (provider, providers, custom_agents) = state
        .db
        .call(move |conn| {
            let provider = repo::upsert_provider(conn, &secrets, input)?;
            Ok((provider, repo::list_providers(conn, &secrets)?, repo::list_custom_agents(conn)?))
        })
        .await?;
    quota::refresh_providers(&state).await?;
    if body.get("setAsManualFallback").is_some_and(orchestrator::claude_stream::truthy) {
        let model = provider["selectedModel"]
            .as_str()
            .filter(|m| !m.is_empty())
            .or_else(|| provider["models"][0].as_str())
            .unwrap_or_default()
            .to_string();
        if !model.is_empty() {
            let patch = json!({ "manualFallback": { "targetKind": "api", "providerId": provider["id"], "modelId": model, "label": provider["name"] } });
            state.db.call(move |conn| orchestrator::store::save_policy(conn, &patch)).await?;
        }
    }
    let agents = state.agents(None).await?;
    let (policy, pool) = routing_state(&state, None).await?;
    state.hub.broadcast(&json!({ "type": "PROVIDERS_UPDATED", "providers": providers, "customAgents": custom_agents }));
    state.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": state.cli_store() }));
    state.hub.broadcast(&json!({ "type": "ROUTING_POLICY_UPDATED", "policy": policy, "pool": pool }));
    let snapshot = snapshot(&state, false).await?;
    ok(json!({ "provider": provider, "providers": providers, "routingPolicy": policy, "routingPool": pool, "snapshot": snapshot }))
}

/// Sets or clears the model a CLI agent is run with.
async fn cli_override(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let body = body_json(&headers, body).await?;
    let Some(agent) = trimmed(&body, "agentId") else {
        return Err(ApiError::bad_request("缺少目标 CLI 智能体 ID", "INVALID_CLI_OVERRIDE"));
    };
    let model = trimmed(&body, "modelId");
    let cleared = model.is_none();
    let overrides = state.db.call(move |conn| repo::set_cli_model_override(conn, &agent, model.as_deref())).await?;
    if cleared {
        quota::refresh_cli(&state).await;
    }
    let (agents, _, pool) = announce_agents_and_routing(&state).await?;
    let snapshot = snapshot(&state, false).await?;
    ok(json!({ "cliModelOverrides": overrides, "agents": agents, "pool": pool, "snapshot": snapshot }))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use super::*;

    fn test_state(data: &std::path::Path) -> Shared {
        let hub = Arc::new(crate::server::Hub::default());
        Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db: crate::db::Db::start(crate::db::open_database(data).unwrap().conn),
            secrets: Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
            hub,
            installs: crate::install::Installs::default(),
            home: data.to_path_buf(),
            data_dir: data.to_path_buf(),
            workspace: data.to_string_lossy().into_owned(),
            ui: None,
            cli_store: RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(data),
            skills: crate::skills::Library::open(data),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        })
    }

    #[tokio::test]
    async fn n15_import_blocks_ccswitch_channel_without_consent() {
        let data = crate::util::test_dir("relay-import-consent");
        let db_path = ccswitch::db_path(&data);
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, settings_config TEXT, is_current INTEGER);
             INSERT INTO providers VALUES ('ch1', 'claude', 'LocalCh', '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/v1\",\"ANTHROPIC_AUTH_TOKEN\":\"cc-secret\"}}', 1);",
        )
        .unwrap();
        drop(conn);

        let state = test_state(&data);
        let body = json!({ "relayId": "cc-switch", "channelId": "ch1" });
        // Without cc-switch grant, import_payload refuses (returns Ok(None) -> 404).
        let blocked = import_payload(&state, &body, "cc-switch").await.unwrap();
        assert!(blocked.is_none(), "cc-switch import must be blocked without consent");

        // After granting cc-switch, import_payload succeeds.
        state.db.call(|conn| repo::set_source_granted(conn, "cc-switch", true)).await.unwrap();
        state.relays.forget();
        let allowed = import_payload(&state, &body, "cc-switch").await.unwrap();
        assert!(allowed.is_some(), "cc-switch import should succeed once granted");
        assert_eq!(allowed.unwrap().api_key, "cc-secret");

        state.db.close();
    }
}
