//! HTTP and WebSocket server: shared state, the access pipeline that runs before every route,
//! the router, the fallback for contract routes this stage does not serve yet, and the event hub.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use futures_util::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::access::{ALLOW_HEADERS, ALLOW_METHODS, Access, SOCKET_PROTOCOL, Upgrade};
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::repo;
use crate::secret::SecretBox;
use crate::ui::{self, Ui};
use crate::{logging, routes};
use rusqlite::Connection;

/// Protocol version of the contract this kernel implements (`info.version` of openapi.yaml).
pub const PROTOCOL_VERSION: i64 = 3;
/// Largest JSON request body.
pub const JSON_BODY_LIMIT: usize = 2 * 1024 * 1024;

pub struct AppState {
    pub access: Access,
    pub db: Db,
    pub secrets: Arc<SecretBox>,
    pub hub: Arc<Hub>,
    /// Worker terminals (`PTY_*`).
    pub pty: crate::pty::PtyManager,
    /// CLI installs in progress.
    pub installs: crate::install::Installs,
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub workspace: String,
    pub ui: Option<Ui>,
    pub cli_store: RwLock<Vec<Value>>,
    /// First installed CLI at start, else `claude` (`firstInstalledCli`).
    pub first_installed_cli: String,
    /// Agent overlays and running planners.
    pub orchestrator: crate::orchestrator::Orchestrator,
    /// Model and usage view of each agent.
    pub quotas: crate::quota::Tracker,
    /// The skill library in `<data>/skills`.
    pub skills: crate::skills::Library,
    /// The last local relay scan.
    pub relays: crate::relays::Cache,
    /// Code index builds (one per project at a time).
    pub code_index: crate::code_index::Indexer,
}

pub type Shared = Arc<AppState>;

/// What the database knows of the members.
struct StoredMembers {
    custom: Vec<Value>,
    ready: Vec<(String, bool, Option<String>)>,
    supervisor: String,
    overrides: serde_json::Map<String, Value>,
}

impl StoredMembers {
    fn read(conn: &Connection, secrets: &SecretBox, supervisor: Option<String>, fallback: String) -> ApiResult<StoredMembers> {
        let supervisor = match supervisor {
            Some(s) => s,
            None => {
                repo::list_sessions(conn)?.first().and_then(|s| s["supervisorAgentId"].as_str().map(str::to_string)).unwrap_or(fallback)
            }
        };
        Ok(StoredMembers {
            custom: repo::list_custom_agents(conn)?,
            ready: repo::provider_readiness(conn, secrets)?,
            supervisor,
            overrides: repo::cli_model_overrides(conn)?,
        })
    }
}

impl AppState {
    /// The cached CLI store with install progress laid over it (`getCachedCliStore`).
    pub fn cli_store(&self) -> Vec<Value> {
        let mut store = self.cli_store.read().unwrap_or_else(|p| p.into_inner()).clone();
        for item in &mut store {
            if let Value::Object(item) = item {
                self.installs.overlay(item);
            }
        }
        store
    }

    /// `orchestrator.getAgents(supervisor)`.
    pub async fn agents(&self, supervisor: Option<String>) -> ApiResult<Vec<Value>> {
        let secrets = self.secrets.clone();
        let fallback = self.first_installed_cli.clone();
        let stored = self.db.call(move |conn| StoredMembers::read(conn, &secrets, supervisor, fallback)).await?;
        let mut agents = self.members(stored);
        // Told of a CLI only: `modelId` of an API member says it already.
        for agent in agents.iter_mut().filter(|a| a["kind"] == "api") {
            agent.as_object_mut().and_then(|a| a.shift_remove("taskModel"));
        }
        Ok(agents)
    }

    /// [`AppState::agents`] inside a call to the database, for what must hold together with it; an API member
    /// has its `taskModel` too, since its `modelId` is another one while it plans.
    pub fn agents_in(&self, conn: &Connection, supervisor: Option<String>) -> ApiResult<Vec<Value>> {
        Ok(self.members(StoredMembers::read(conn, &self.secrets, supervisor, self.first_installed_cli.clone())?))
    }

    fn members(&self, stored: StoredMembers) -> Vec<Value> {
        let StoredMembers { custom, ready, supervisor, overrides } = stored;
        let lookup = |id: &str| ready.iter().find(|(pid, _, _)| pid == id).map(|(_, r, m)| (*r, m.clone())).unwrap_or((false, None));
        let mut agents = crate::cli::build_agents(&self.cli_store(), &custom, &lookup, &supervisor, &self.quotas);
        // A CLI's model chosen in the settings wins over its own config (`getAgents`).
        for agent in agents.iter_mut().filter(|a| a["kind"] == "cli") {
            let Some(model) =
                agent["id"].as_str().and_then(|id| overrides.get(id)).and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty())
            else {
                // `taskModel`: what a task tells the tool. Without one the tool uses its own default.
                if let Some(model) = agent["id"].as_str().and_then(|id| self.quotas.configured(id)) {
                    agent["taskModel"] = json!(model);
                }
                continue;
            };
            agent["taskModel"] = json!(model);
            agent["modelId"] = json!(model);
            if agent.get("quota").is_some_and(Value::is_object) {
                agent["quota"]["modelId"] = json!(model);
            }
        }
        self.orchestrator.apply_overlays(&mut agents);
        agents
    }

    /// Tells everybody the members (`AGENTS_UPDATED`), as [`AppState::agents`] has them. One at a time, from
    /// before they are read until they are told: read by two tasks at once, the older list could be told
    /// last, and a member would be shown at work after he has finished until something else is told.
    ///
    /// Whoever comes in between waits, none is dropped. How long is up to the database: each one reads it once
    /// ([`AppState::announce_agents_of`] twice), after what was asked of it before. A read waits for no other
    /// process (WAL); a write asked for earlier may, up to 5 s each time (`busy_timeout`). `Db::call` itself
    /// has no limit.
    pub async fn announce_agents(&self, supervisor: Option<String>) -> ApiResult<Vec<Value>> {
        let _turn = self.hub.announcing.lock().await;
        self.tell_agents(supervisor).await
    }

    /// [`AppState::announce_agents`] with whoever leads the session when its turn has come.
    pub async fn announce_agents_of(&self, session_id: &str) -> ApiResult<Vec<Value>> {
        let _turn = self.hub.announcing.lock().await;
        let sid = session_id.to_string();
        let session = self.db.call(move |conn| repo::get_session(conn, &sid)).await?;
        self.tell_agents(session.and_then(|s| s["supervisorAgentId"].as_str().map(str::to_string))).await
    }

    /// Only for the holder of `Hub::announcing`.
    async fn tell_agents(&self, supervisor: Option<String>) -> ApiResult<Vec<Value>> {
        let agents = self.agents(supervisor).await?;
        self.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": self.cli_store() }));
        Ok(agents)
    }
}

// ---------------------------------------------------------------------------------------------
// Event hub

enum Outgoing {
    Text(Arc<str>),
    /// A snapshot that must reach this socket before anything queued after it.
    Snapshot(oneshot::Receiver<String>),
    Close,
}

struct Client {
    sender: mpsc::UnboundedSender<Outgoing>,
    /// Session named by this socket's last `SUBSCRIBE_SESSION`.
    session: Option<String>,
}

#[derive(Default)]
pub struct Hub {
    clients: Mutex<HashMap<u64, Client>>,
    next: AtomicU64,
    /// Held while the members are read and told (`AppState::announce_agents`).
    pub(crate) announcing: tokio::sync::Mutex<()>,
    /// Where `world::events` hears how many members are available (`watch_team`).
    team: Mutex<Option<mpsc::UnboundedSender<i64>>>,
    /// Held while a scheduled task hands its message over; shutdown waits for it (`schedule::tick`).
    pub posting: tokio::sync::Mutex<()>,
    #[cfg(test)]
    taps: Mutex<Vec<mpsc::UnboundedSender<Value>>>,
}

/// Forwards terminal output to sockets as `PTY_DATA` (ws.md); a terminal's exit has no event.
pub fn pty_events(hub: Arc<Hub>) -> crate::pty::PtyEvents {
    Arc::new(move |event| {
        if let crate::pty::PtyEvent::Data { id, session_id, data } = event {
            hub.broadcast(&serde_json::json!({
                "type": "PTY_DATA",
                "threadId": id,
                "sessionId": session_id,
                "data": data,
                "timestamp": crate::util::now_ms(),
            }));
        }
    })
}

/// Events that only go to sockets subscribed to their session (or to none), ws.md.
fn session_filtered(event: &Value) -> Option<&str> {
    match event["type"].as_str() {
        Some("PTY_DATA") | Some("MESSAGE_STREAM_DELTA") => Some(event["sessionId"].as_str().unwrap_or_default()),
        _ => None,
    }
}

impl Hub {
    /// Sends one server event to every connected socket; `PTY_DATA` and `MESSAGE_STREAM_DELTA`
    /// skip sockets subscribed to another session.
    pub fn broadcast(&self, event: &Value) {
        #[cfg(test)]
        {
            self.taps.lock().unwrap_or_else(|p| p.into_inner()).retain(|tx| tx.send(event.clone()).is_ok());
        }
        if event["type"] == "AGENTS_UPDATED" {
            self.tell_team(event["agents"].as_array().map(Vec::as_slice).unwrap_or_default());
        }
        let text: Arc<str> = Arc::from(event.to_string());
        let only = session_filtered(event);
        for client in self.clients.lock().unwrap_or_else(|p| p.into_inner()).values() {
            if let (Some(session), Some(subscribed)) = (only, client.session.as_deref())
                && session != subscribed
            {
                continue;
            }
            let _ = client.sender.send(Outgoing::Text(text.clone()));
        }
    }

    /// The number of available members, each time the member list is announced.
    pub fn watch_team(&self) -> mpsc::UnboundedReceiver<i64> {
        let (sender, receiver) = mpsc::unbounded_channel();
        *self.team.lock().unwrap_or_else(|p| p.into_inner()) = Some(sender);
        receiver
    }

    /// Passes on how many of `agents` (an `AgentInfo[]`) are available: installed, or ready to call.
    pub fn tell_team(&self, agents: &[Value]) {
        if let Some(sender) = self.team.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = sender.send(agents.iter().filter(|agent| agent["installed"] == true).count() as i64);
        }
    }

    fn join(&self, sender: mpsc::UnboundedSender<Outgoing>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.clients.lock().unwrap_or_else(|p| p.into_inner()).insert(id, Client { sender, session: None });
        id
    }

    fn subscribe(&self, id: u64, session: String) {
        if let Some(client) = self.clients.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&id) {
            client.session = Some(session);
        }
    }

    fn leave(&self, id: u64) {
        self.clients.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
    }

    /// Asks every socket to close; used on shutdown.
    pub fn close_all(&self) {
        for (_, client) in self.clients.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            let _ = client.sender.send(Outgoing::Close);
        }
    }

    /// Captures all broadcast events (survives `close_all`) for unit tests.
    #[cfg(test)]
    pub fn tap_for_test(&self) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.taps.lock().unwrap_or_else(|p| p.into_inner()).push(tx);
        rx
    }
}

// ---------------------------------------------------------------------------------------------
// Request helpers

/// Reads a request body up to `limit` bytes; larger bodies are `413`.
pub async fn read_body(headers: &HeaderMap, body: Body, limit: usize) -> ApiResult<Bytes> {
    let too_large = || ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "请求内容过大", Some("PAYLOAD_TOO_LARGE"));
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    axum::body::to_bytes(body, limit).await.map_err(|_| too_large())
}

/// Parses a JSON body into a typed request. An empty body counts as `{}`; malformed JSON or a
/// field of the wrong type is `400` with the route's code.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8], message: &'static str, code: &'static str) -> ApiResult<T> {
    let source: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) { b"{}" } else { bytes };
    serde_json::from_slice(source).map_err(|_| ApiError::bad_request(message, code))
}

/// Runs work that changes something to its end even when the client goes away: axum drops the handler of
/// a closed connection wherever it waits, which left an approved run without workers, a local folder
/// project taken until the kernel was started again, or a copy half deleted.
pub async fn to_the_end<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> ApiResult<T> {
    match tokio::spawn(work).await {
        Ok(done) => Ok(done),
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "内核正在关闭", None)),
    }
}

pub fn json_response(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}

// ---------------------------------------------------------------------------------------------
// Access pipeline (process.md "HTTP surface rules shared by all routes", ws.md "Connecting")

fn is_upgrade(headers: &HeaderMap) -> bool {
    headers.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

/// A refused upgrade is a bare HTTP answer, like the TypeScript kernel's raw socket reply.
fn rejected(status: u16) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
    response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    response.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    response.extensions_mut().insert(hyper::ext::ReasonPhrase::from_static(b"Rejected"));
    response
}

fn is_api(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

async fn pipeline(State(state): State<Shared>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    if is_upgrade(request.headers()) {
        let target = request.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
        return match state.access.check_upgrade(target, request.headers()) {
            Upgrade::Accept => next.run(request).await,
            Upgrade::Refuse(status) => rejected(status),
        };
    }
    if !state.access.guard_allows(request.headers()) {
        return json_response(StatusCode::FORBIDDEN, json!({ "error": "不允许的本机请求来源" }));
    }
    let cors = state.access.cors_origin(request.headers());
    let mut response = if request.method() == Method::OPTIONS {
        let mut preflight = StatusCode::NO_CONTENT.into_response();
        let headers = preflight.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static(ALLOW_METHODS));
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static(ALLOW_HEADERS));
        preflight
    } else if is_api(&path) {
        if !state.access.authorized(request.headers()) {
            let mut refused = json_response(StatusCode::UNAUTHORIZED, json!({ "error": "本机会话无效，请重新连接" }));
            refused.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            refused
        } else {
            let mut answer = next.run(request).await;
            let headers = answer.headers_mut();
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            answer
        }
    } else if path == "/ws" || path.starts_with("/ws/") {
        ui::not_found()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if let Some(origin) = cors {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

// ---------------------------------------------------------------------------------------------
// Routes the contract has and this kernel does not serve yet

/// Every operation of docs/kernel-contract/openapi.yaml under /api (checked by a test).
pub const CONTRACT_OPERATIONS: &[&str] = &[
    "GET /api/agents",
    "POST /api/agents/quota/refresh",
    "POST /api/agents/scan",
    "GET /api/bootstrap",
    "GET /api/cli-store",
    "POST /api/cli-store/{id}/install",
    "POST /api/custom-agents",
    "DELETE /api/custom-agents/{id}",
    "GET /api/deliveries/pending",
    "GET /api/external-sources",
    "PUT /api/external-sources/{id}",
    "GET /api/health",
    "GET /api/local-projects",
    "POST /api/local-projects",
    "POST /api/local-projects/inspect",
    "GET /api/local-projects/leftovers",
    "DELETE /api/local-projects/leftovers/{name}",
    "GET /api/local-projects/{id}",
    "PATCH /api/local-projects/{id}",
    "DELETE /api/local-projects/{id}",
    "POST /api/local-projects/{id}/answer",
    "POST /api/local-projects/{id}/cancel",
    "POST /api/local-projects/{id}/recognize",
    "POST /api/local-projects/{id}/refresh",
    "GET /api/local-relays",
    "PUT /api/local-relays/cli-override",
    "POST /api/local-relays/import",
    "POST /api/local-relays/scan",
    "GET /api/logs/recent",
    "GET /api/memories",
    "POST /api/memories",
    "PATCH /api/memories/{id}",
    "DELETE /api/memories/{id}",
    "GET /api/messages/{id}/detail",
    "GET /api/office3d/diy-config",
    "PUT /api/office3d/diy-config",
    "GET /api/org",
    "PUT /api/org",
    "POST /api/org/check",
    "GET /api/org/export",
    "POST /api/org/import",
    "GET /api/org/presets",
    "POST /api/org/switch-off",
    "GET /api/providers",
    "POST /api/providers",
    "DELETE /api/providers/{id}",
    "POST /api/providers/test",
    "GET /api/providers/balance-query",
    "PUT /api/providers/balance-query",
    "GET /api/repo/blueprint",
    "POST /api/repo/context-pack",
    "POST /api/repo/index",
    "GET /api/repo/map",
    "GET /api/repo/references",
    "GET /api/repo/status",
    "GET /api/repo/symbol/body",
    "GET /api/repo/symbols/search",
    "GET /api/routing-policy",
    "PUT /api/routing-policy",
    "GET /api/routing-policy/dispatch-logs",
    "DELETE /api/routing-policy/dispatch-logs",
    "POST /api/routing-policy/simulate",
    "GET /api/schedules/{id}",
    "PATCH /api/schedules/{id}",
    "DELETE /api/schedules/{id}",
    "POST /api/schedules/{id}/run",
    "GET /api/schedules/{id}/runs",
    "GET /api/sessions",
    "POST /api/sessions",
    "GET /api/sessions/{id}",
    "PATCH /api/sessions/{id}",
    "DELETE /api/sessions/{id}",
    "POST /api/sessions/{id}/compact",
    "GET /api/sessions/{id}/context-packs",
    "POST /api/sessions/{id}/deliveries/{runId}/check",
    "POST /api/sessions/{id}/deliveries/{runId}/undo",
    "GET /api/sessions/{id}/draft",
    "PUT /api/sessions/{id}/draft",
    "GET /api/sessions/{id}/enabled-skills",
    "GET /api/sessions/{id}/history/search",
    "POST /api/sessions/{id}/messages",
    "GET /api/sessions/{id}/original-instruction",
    "GET /api/sessions/{id}/plan/{planId}/card",
    "GET /api/sessions/{id}/plan/{planId}/dispatch-preview",
    "GET /api/sessions/{id}/plan/{planId}/teams",
    "POST /api/sessions/{id}/plan/{planId}/teams",
    "POST /api/sessions/{id}/plan/approve",
    "POST /api/sessions/{id}/plan/cancel",
    "POST /api/sessions/{id}/plan/revise",
    "GET /api/sessions/{id}/plugins",
    "PATCH /api/sessions/{id}/plugins",
    "GET /api/sessions/{id}/project-insights",
    "GET /api/sessions/{id}/recoveries",
    "POST /api/sessions/{id}/recoveries/{runId}",
    "POST /api/sessions/{id}/recoveries/{runId}/conflict-content",
    "GET /api/sessions/{id}/schedules",
    "POST /api/sessions/{id}/schedules",
    "POST /api/sessions/{id}/stop-all",
    "GET /api/sessions/{id}/timeline",
    "POST /api/sessions/{id}/uploads",
    "GET /api/skills",
    "POST /api/skills",
    "DELETE /api/skills/{id}",
    "POST /api/skills/import",
    "GET /api/telemetry/token-efficiency",
    "POST /api/threads/{id}/intervene",
    "GET /api/uploads/{sessionId}/{filename}",
    "GET /api/workbench",
    "PATCH /api/workbench",
    "GET /api/workspace-commands",
    "DELETE /api/workspace-commands/{id}",
    "POST /api/workspace-commands/{id}/decision",
    "GET /api/workspace/asset",
    "GET /api/workspace/file",
    "GET /api/workspace/tree",
    "GET /api/worktree-leftovers",
    "POST /api/worktree-leftovers/inspect",
    "POST /api/worktree-leftovers/remove",
    "POST /api/worktree-leftovers/strike-out",
    "GET /api/world",
    "GET /api/world/catalog",
    "DELETE /api/world/layout/decor/{slot}",
    "PUT /api/world/layout/decor/{slot}",
    "DELETE /api/world/layout/placements/{ownedId}",
    "PUT /api/world/layout/placements/{ownedId}",
    "GET /api/world/ledger",
    "PUT /api/world/milestones/seen",
    "PATCH /api/world/members/{agentId}",
    "DELETE /api/world/members/{agentId}/equipment/{slot}",
    "PUT /api/world/members/{agentId}/equipment/{slot}",
    "PATCH /api/world/profile",
    "POST /api/world/purchases",
];

fn template_matches(template: &str, path: &str) -> bool {
    let parts: Vec<&str> = template.split('/').collect();
    let given: Vec<&str> = path.split('/').collect();
    parts.len() == given.len() && parts.iter().zip(&given).all(|(t, g)| (t.starts_with('{') && !g.is_empty()) || t == g)
}

/// A contract operation without a handler here is `501 NOT_IMPLEMENTED`; anything else is `404`.
pub fn unserved(method: &Method, path: &str) -> Response {
    let method = if method == Method::HEAD { "GET" } else { method.as_str() };
    let known = CONTRACT_OPERATIONS.iter().any(|op| op.split_once(' ').is_some_and(|(m, t)| m == method && template_matches(t, path)));
    if known {
        ApiError::not_implemented().into_response()
    } else {
        json_response(StatusCode::NOT_FOUND, json!({ "error": "接口不存在", "code": "NOT_FOUND" }))
    }
}

async fn fallback(State(state): State<Shared>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    if is_api(&path) {
        return unserved(request.method(), &path);
    }
    match (&state.ui, request.method()) {
        (Some(ui), &Method::GET | &Method::HEAD) => ui.serve(&path).await,
        _ => ui::not_found(),
    }
}

// ---------------------------------------------------------------------------------------------
// WebSocket

async fn ws_upgrade(State(state): State<Shared>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .protocols([SOCKET_PROTOCOL])
        .on_failed_upgrade(|error: axum::Error| logging::warn("WS", "WebSocket 握手连接中断", json!({ "error": error.to_string() })))
        .on_upgrade(move |socket| client(state, socket))
}

/// One socket: a writer that keeps queue order and a reader for client frames.
async fn client(state: Shared, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (sender, mut queue) = mpsc::unbounded_channel::<Outgoing>();
    let id = state.hub.join(sender.clone());
    let writer = tokio::spawn(async move {
        while let Some(item) = queue.recv().await {
            let text = match item {
                Outgoing::Text(text) => text.to_string(),
                Outgoing::Snapshot(pending) => match pending.await {
                    Ok(text) => text,
                    Err(_) => continue,
                },
                Outgoing::Close => {
                    let _ = sink.send(Message::Close(Some(CloseFrame { code: 1001, reason: "".into() }))).await;
                    break;
                }
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    let mut resumed = false;
    while let Some(Ok(message)) = stream.next().await {
        let text = match message {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Message::Close(_) => break,
            _ => continue,
        };
        // Frames the kernel cannot use are ignored without an answer (ws.md).
        let Ok(frame) = serde_json::from_str::<Value>(&text) else { continue };
        match frame["type"].as_str() {
            Some("SUBSCRIBE_SESSION") => {
                let Some(session_id) = frame["sessionId"].as_str().filter(|s| !s.is_empty()).map(str::to_string) else { continue };
                state.hub.subscribe(id, session_id.clone());
                if frame["resume"] == true && !resumed {
                    resumed = true;
                    let (reply, pending) = oneshot::channel();
                    let _ = sender.send(Outgoing::Snapshot(pending));
                    let state = state.clone();
                    let timeline = frame.get("timeline").filter(|t| t.is_object()).cloned();
                    tokio::spawn(async move {
                        match resume_event(&state, session_id, timeline).await {
                            Ok(event) => {
                                let _ = reply.send(event.to_string());
                            }
                            Err(error) => drop(error.into_response()),
                        }
                    });
                }
            }
            // Unknown threads and malformed values are ignored (ws.md).
            Some("PTY_INPUT") => {
                if let (Some(thread), Some(data)) = (frame["threadId"].as_str(), frame["data"].as_str()) {
                    state.pty.write(thread, data);
                }
            }
            Some("PTY_RESIZE") => {
                let size = |v: &Value| v.as_u64().and_then(|n| u16::try_from(n).ok());
                if let (Some(thread), Some(cols), Some(rows)) = (frame["threadId"].as_str(), size(&frame["cols"]), size(&frame["rows"])) {
                    state.pty.resize(thread, cols, rows);
                }
            }
            _ => {}
        }
    }
    state.hub.leave(id);
    drop(sender);
    let _ = writer.await;
}

/// `SESSION_RESUMED` for one socket, windowed and filtered by the versions the client knows.
async fn resume_event(state: &Shared, session_id: String, timeline: Option<Value>) -> ApiResult<Value> {
    let id = session_id.clone();
    let (mut detail, order) = state
        .db
        .call(move |conn| {
            let cursor = timeline.as_ref().map(|t| repo::Cursor {
                end: t["end"].as_str().filter(|e| e.chars().count() <= 256).map(str::to_string),
                ..Default::default()
            });
            let mut detail = repo::session_detail(conn, &id, cursor.as_ref())?;
            let mut order = None;
            if let Some(detail) = detail.as_mut()
                && let Some(history) = detail.get("history").cloned()
            {
                order =
                    Some(detail["messages"].as_array().map(|m| m.iter().map(|m| m["id"].clone()).collect::<Vec<_>>()).unwrap_or_default());
                if let Some(known) = timeline.as_ref().and_then(|t| t["known"].as_object()) {
                    let versions = &history["versions"];
                    if let Some(messages) = detail["messages"].as_array_mut() {
                        messages.retain(|m| {
                            let mid = m["id"].as_str().unwrap_or_default();
                            known.get(mid) != Some(&versions[mid])
                        });
                    }
                }
            }
            Ok((detail, order))
        })
        .await?;
    if let Some(detail) = detail.as_mut() {
        crate::orchestrator::exit_confirm::overlay_session(state, detail);
    }
    let mut event = json!({ "type": "SESSION_RESUMED", "sessionId": session_id, "detail": detail });
    if let Some(order) = order {
        event["order"] = Value::Array(order);
    }
    Ok(event)
}

// ---------------------------------------------------------------------------------------------

pub fn router(state: Shared) -> Router {
    crate::worktree::list::List::of(&state.data_dir).bind_hub(&state.hub);
    routes::api(Router::new())
        .route("/ws", get(ws_upgrade))
        .route("/ws/{*rest}", any(|| async { ui::not_found() }))
        .fallback(fallback)
        .method_not_allowed_fallback(|request: Request| async move { unserved(request.method(), request.uri().path()) })
        .layer(middleware::from_fn_with_state(state.clone(), pipeline))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(receiver: &mut mpsc::UnboundedReceiver<Outgoing>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(item) = receiver.try_recv() {
            if let Outgoing::Text(text) = item {
                out.push(text.to_string());
            }
        }
        out
    }

    #[tokio::test]
    async fn work_goes_on_after_its_caller_went_away() {
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let (tell, told) = tokio::sync::oneshot::channel();
        let work = async move {
            wait.await.unwrap();
            tell.send("done").unwrap();
        };
        assert!(tokio::time::timeout(std::time::Duration::from_millis(50), to_the_end(work)).await.is_err());
        go.send(()).unwrap();
        assert_eq!(told.await, Ok("done"));
        assert!(matches!(to_the_end(async { 7 }).await, Ok(7)));
    }

    /// ws.md: terminal output and stream deltas skip sockets subscribed to another session.
    #[test]
    fn terminal_output_reaches_only_sockets_of_its_session() {
        let hub = Hub::default();
        let (a, mut a_rx) = mpsc::unbounded_channel();
        let (b, mut b_rx) = mpsc::unbounded_channel();
        let (c, mut c_rx) = mpsc::unbounded_channel();
        let (a_id, b_id) = (hub.join(a), hub.join(b));
        hub.join(c);
        hub.subscribe(a_id, "s1".into());
        hub.subscribe(b_id, "s2".into());

        let hub = Arc::new(hub);
        let events = pty_events(hub.clone());
        events(crate::pty::PtyEvent::Data { id: "t1".into(), session_id: "s1".into(), data: "hi".into() });
        hub.broadcast(&serde_json::json!({ "type": "MESSAGE_STREAM_DELTA", "sessionId": "s2", "delta": "x" }));
        hub.broadcast(&serde_json::json!({ "type": "SESSION_UPDATED", "session": {} }));

        let a = texts(&mut a_rx);
        assert_eq!(a.len(), 2, "{a:?}");
        let data: Value = serde_json::from_str(&a[0]).unwrap();
        assert_eq!((data["type"].as_str(), data["threadId"].as_str(), data["data"].as_str()), (Some("PTY_DATA"), Some("t1"), Some("hi")));
        assert!(data["timestamp"].is_u64());
        assert!(a[1].contains("SESSION_UPDATED"));
        let b = texts(&mut b_rx);
        assert_eq!(b.len(), 2, "{b:?}");
        assert!(b[0].contains("MESSAGE_STREAM_DELTA"));
        // A socket that never subscribed receives everything.
        assert_eq!(texts(&mut c_rx).len(), 3);
    }

    /// The list above must stay equal to the /api operations of openapi.yaml.
    #[test]
    fn contract_operation_list_matches_openapi() {
        let yaml = include_str!("../../../docs/kernel-contract/openapi.yaml");
        let mut found = Vec::new();
        let mut current: Option<String> = None;
        for line in yaml.lines() {
            if let Some(rest) = line.strip_prefix("  \"/") {
                current = rest.split_once('"').map(|(p, _)| format!("/{p}"));
            } else if line.starts_with("components:") {
                break;
            } else if let Some(path) = &current {
                for method in ["get", "post", "put", "patch", "delete", "head"] {
                    if line == format!("    {method}:") && path.starts_with("/api/") {
                        found.push(format!("{} {path}", method.to_uppercase()));
                    }
                }
            }
        }
        let mut listed: Vec<String> = CONTRACT_OPERATIONS.iter().map(|s| s.to_string()).collect();
        listed.sort();
        found.sort();
        assert_eq!(listed, found);
    }

    #[test]
    fn templates_match_single_segments() {
        assert!(template_matches("/api/sessions/{id}/plan/{planId}/teams", "/api/sessions/a/plan/b/teams"));
        assert!(!template_matches("/api/sessions/{id}", "/api/sessions/a/b"));
        assert!(!template_matches("/api/sessions/{id}", "/api/sessions/"));
        assert_eq!(unserved(&Method::GET, "/api/repo/map").status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(unserved(&Method::GET, "/api/not-a-route").status(), StatusCode::NOT_FOUND);
    }

    fn minimal_state(data: &std::path::Path) -> Shared {
        let hub = Arc::new(Hub::default());
        Arc::new(AppState {
            access: Access::new(0, false),
            db: Db::start(crate::db::open_database(data).unwrap().conn),
            secrets: Arc::new(SecretBox::new(data.join("secret.key"))),
            pty: crate::pty::PtyManager::new(pty_events(hub.clone())),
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

    /// Polls `work` once: it gets as far as it can without the database's answer or another's turn.
    async fn begin(work: std::pin::Pin<&mut impl Future>) {
        let mut work = Some(work);
        std::future::poll_fn(|cx| {
            assert!(work.take().unwrap().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_members_are_read_and_told_in_one_turn() {
        let data = crate::util::test_dir("server-announce");
        let state = minimal_state(&data);
        *state.cli_store.write().unwrap() = vec![json!({"id": "claude", "name": "claude", "displayName": "c", "installed": true})];
        let mut told = state.hub.tap_for_test();
        let mut progress = || {
            let events: Vec<Value> = std::iter::from_fn(|| told.try_recv().ok()).collect();
            events.iter().map(|e| e["agents"][0]["progress"].as_i64().unwrap()).collect::<Vec<_>>()
        };
        let at = |progress| {
            state.orchestrator.set_overlay("claude", Some(crate::orchestrator::Overlay { status: "PLANNING", progress, title: None }))
        };
        // Whoever waits for his turn has not read the members yet.
        let turn = state.hub.announcing.lock().await;
        at(20);
        let mut waiting = Box::pin(state.announce_agents(None));
        let mut of_session = Box::pin(state.announce_agents_of("sess_none"));
        for _ in 0..5 {
            begin(waiting.as_mut()).await;
            begin(of_session.as_mut()).await;
            state.db.call(|_| Ok(())).await.unwrap();
        }
        assert_eq!(progress(), [0i64; 0], "told out of turn");
        at(25);
        drop(turn);
        let both = async { tokio::join!(waiting, of_session) };
        let (one, other) = tokio::time::timeout(std::time::Duration::from_secs(60), both).await.expect("the turn does not come");
        assert!(one.is_ok() && other.is_ok());
        assert_eq!(progress(), [25, 25]);
        // The turn lasts until they are told.
        let (go, wait) = std::sync::mpsc::channel::<bool>();
        let mut busy = Box::pin(state.db.call(move |_| Ok(wait.recv().unwrap())));
        begin(busy.as_mut()).await;
        let mut reading = Box::pin(state.announce_agents(None));
        begin(reading.as_mut()).await;
        assert!(state.hub.announcing.try_lock().is_err(), "another could be told in between");
        go.send(true).unwrap();
        assert!(busy.await.unwrap());
        reading.await.unwrap();
        assert!(state.hub.announcing.try_lock().is_ok());
        assert_eq!(progress(), [25]);
    }

    /// While the database stands still everybody who announces waits his turn: none is lost, and one who
    /// gives up lets the next one in.
    #[tokio::test]
    async fn announcements_wait_for_a_busy_database_and_none_is_lost() {
        let data = crate::util::test_dir("server-announce-busy");
        let state = minimal_state(&data);
        let mut told = state.hub.tap_for_test();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut busy = Box::pin(state.db.call(move |_| {
            wait.recv().unwrap();
            Ok(())
        }));
        begin(busy.as_mut()).await;
        let mut gives_up = Box::pin(state.announce_agents(None));
        let mut others: Vec<_> = (0..4).map(|_| Box::pin(state.announce_agents(None))).collect();
        let mut of_session = Box::pin(state.announce_agents_of("sess_none"));
        begin(gives_up.as_mut()).await;
        for other in &mut others {
            begin(other.as_mut()).await;
        }
        begin(of_session.as_mut()).await;
        assert!(told.try_recv().is_err(), "nothing is known yet");
        drop(gives_up);
        go.send(()).unwrap();
        busy.await.unwrap();
        // Only against a test that hangs: an announcement within another would wait for itself.
        let all = async { (futures_util::future::join_all(others).await, of_session.await) };
        let (others, of_session) = tokio::time::timeout(std::time::Duration::from_secs(60), all).await.expect("they wait for each other");
        assert!(others.iter().all(|o| o.is_ok()) && of_session.is_ok());
        let events: Vec<Value> = std::iter::from_fn(|| told.try_recv().ok()).collect();
        assert_eq!(events.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["AGENTS_UPDATED"; 5]);
    }

    /// The product code of this crate, without comments: `(file, line, text)`. Test files, and what follows a
    /// file's `#[cfg(test)] mod … {`, are left out.
    fn product_lines() -> Vec<(String, usize, String)> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut found, mut folders) = (Vec::new(), vec![src.clone()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "tests" {
                        folders.push(path);
                    }
                    continue;
                }
                if !name.ends_with(".rs") || name == "tests.rs" || name.ends_with("_tests.rs") {
                    continue;
                }
                let file = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                for (n, line) in lines.iter().enumerate() {
                    let tests = |next: &&str| next.contains("mod ") && next.ends_with('{');
                    if *line == "#[cfg(test)]" && lines.get(n + 1).is_some_and(tests) {
                        break;
                    }
                    if !line.trim_start().starts_with("//") {
                        found.push((file.clone(), n + 1, line.trim().to_string()));
                    }
                }
            }
        }
        found
    }

    /// The members are told in one place, and only by the holder of the turn. The turn is taken in two
    /// functions, and neither they nor what they call takes it again or waits for others who need it.
    #[test]
    fn the_members_are_told_in_one_place_only() {
        let lines = product_lines();
        assert!(lines.iter().map(|(file, ..)| file).collect::<std::collections::HashSet<_>>().len() > 100, "the source was found");
        let with = |what: &str| -> Vec<String> {
            lines.iter().filter(|(.., text)| text.contains(what)).map(|(file, _, text)| format!("{file}: {text}")).collect()
        };
        assert_eq!(
            with("AGENTS_UPDATED"),
            [
                r#"server.rs: self.hub.broadcast(&json!({ "type": "AGENTS_UPDATED", "agents": agents, "cliStore": self.cli_store() }));"#,
                r#"server.rs: if event["type"] == "AGENTS_UPDATED" {"#,
            ],
            "announce the members with `AppState::announce_agents`"
        );
        let turn = "server.rs: let _turn = self.hub.announcing.lock().await;";
        assert_eq!(with("announcing"), [turn, turn, "server.rs: pub(crate) announcing: tokio::sync::Mutex<()>,"]);
        assert_eq!(with("tell_agents(").len(), 3, "two callers and itself");
        // From the start of a function to the next one.
        let body = |start: &str| {
            let of_server = || lines.iter().filter(|(file, ..)| file == "server.rs").map(|(.., text)| text.as_str());
            assert_eq!(of_server().filter(|l| l.contains(start)).count(), 1, "{start}");
            let rest = of_server().skip_while(|l| !l.contains(start)).skip(1);
            rest.take_while(|l| !l.contains("fn ")).collect::<Vec<_>>().join("\n")
        };
        let held = [
            "fn announce_agents(",
            "fn announce_agents_of(",
            "fn tell_agents(",
            "fn agents(",
            "fn cli_store(",
            "fn broadcast(",
            "fn tell_team(",
        ];
        for start in held {
            let body = body(start);
            assert!(!body.is_empty());
            for again in ["announce", "agents_updated", ".told("] {
                let found = body.lines().filter(|l| l.contains(again) && *l != "let _turn = self.hub.announcing.lock().await;").count();
                assert_eq!(found, 0, "{start} runs while the turn is held, and has `{again}`");
            }
        }
    }

    /// Every operation in CONTRACT_OPERATIONS must match a registered route handler in
    /// `routes::api` and never fall through to `unserved` (501 NOT_IMPLEMENTED).
    #[tokio::test]
    async fn every_contract_operation_has_a_handler_and_never_falls_to_501() {
        let data = crate::util::test_dir("server-contract-handlers");
        let state = minimal_state(&data);
        // `route_layer` runs only on matched routes, never on `fallback` or
        // `method_not_allowed_fallback`, so this verifies route registration without executing
        // side-effectful handlers.
        let app = routes::api(Router::new())
            .route_layer(middleware::from_fn(|_req: Request, _next: Next| async { StatusCode::NO_CONTENT.into_response() }))
            .fallback(fallback)
            .method_not_allowed_fallback(|request: Request| async move { unserved(request.method(), request.uri().path()) })
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let param_re = regex::Regex::new(r"\{[^/]+\}").unwrap();
        let mut missing = Vec::new();
        for op in CONTRACT_OPERATIONS {
            let (method_str, template) = op.split_once(' ').unwrap();
            let method = reqwest::Method::from_bytes(method_str.as_bytes()).unwrap();
            let concrete = param_re.replace_all(template, "sample");
            let resp = client.request(method, format!("{base}{concrete}")).send().await.unwrap();
            if resp.status().as_u16() != 204 {
                missing.push(format!("{op} -> {}", resp.status()));
            }
        }
        assert!(missing.is_empty(), "contract operations without handlers (or falling to 501): {missing:?}");

        // Sanity check: an unknown /api path still returns 404.
        let unknown = client.get(format!("{base}/api/not-a-route")).send().await.unwrap();
        assert_eq!(unknown.status().as_u16(), 404);

        server.abort();
        state.db.close();
        let _ = std::fs::remove_dir_all(&data);
    }

    // TS: kernel-contract-drift.test.ts — every route registered on the running app is in openapi.yaml
    #[test]
    fn every_registered_api_route_is_in_contract_operations() {
        let param_re = regex::Regex::new(r"\{[^/]+\}").unwrap();
        let normalize = |op: &str| {
            let (m, p) = op.split_once(' ').unwrap();
            format!("{m} {}", param_re.replace_all(p, "{}"))
        };
        let documented: std::collections::HashSet<String> = CONTRACT_OPERATIONS.iter().map(|op| normalize(op)).collect();

        // axum 0.8 Router does not expose registered route enumeration; inspect every route file
        // mounted by `routes::api` via `include_str!`.
        let route_sources: &[(&str, &str)] = &[
            ("routes.rs", include_str!("routes.rs")),
            ("code_index/routes.rs", include_str!("code_index/routes.rs")),
            ("workspace_files.rs", include_str!("workspace_files.rs")),
            ("workbench.rs", include_str!("workbench.rs")),
            ("relays/routes.rs", include_str!("relays/routes.rs")),
            ("provider_routes.rs", include_str!("provider_routes.rs")),
            ("settings_routes.rs", include_str!("settings_routes.rs")),
            ("world/routes.rs", include_str!("world/routes.rs")),
            ("local/routes.rs", include_str!("local/routes.rs")),
            ("org/routes.rs", include_str!("org/routes.rs")),
            ("schedule/routes.rs", include_str!("schedule/routes.rs")),
            ("run_routes.rs", include_str!("run_routes.rs")),
            ("plan_routes.rs", include_str!("plan_routes.rs")),
            ("consent.rs", include_str!("consent.rs")),
        ];
        let method_re = regex::Regex::new(r"(?:^|[^A-Za-z0-9_])(get|post|put|patch|delete)\s*\(").unwrap();

        let mut registered = Vec::new();
        for (file, src) in route_sources {
            let mut offset = 0usize;
            while let Some(pos) = src[offset..].find(".route(") {
                let start = offset + pos + ".route(".len();
                let bytes = src.as_bytes();
                let mut depth = 1usize;
                let mut i = start;
                let mut in_str = false;
                let mut escaped = false;
                while i < bytes.len() && depth > 0 {
                    let b = bytes[i];
                    if in_str {
                        if escaped {
                            escaped = false;
                        } else if b == b'\\' {
                            escaped = true;
                        } else if b == b'"' {
                            in_str = false;
                        }
                    } else {
                        match b {
                            b'"' => in_str = true,
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            _ => {}
                        }
                    }
                    i += 1;
                }
                let call = &src[start..i.saturating_sub(1)];
                offset = i;

                let trimmed = call.trim_start();
                if let Some(rest) = trimmed.strip_prefix('"')
                    && let Some(end_q) = rest.find('"')
                {
                    let path = &rest[..end_q];
                    if !path.starts_with("/api/") {
                        continue;
                    }
                    let handler_part = &rest[end_q + 1..];
                    for cap in method_re.captures_iter(handler_part) {
                        let method = cap[1].to_ascii_uppercase();
                        registered.push((format!("{method} {path}"), *file));
                    }
                }
            }
        }

        assert!(!registered.is_empty(), "must find registered /api routes");
        let mut undocumented = Vec::new();
        for (op, file) in &registered {
            if !documented.contains(&normalize(op)) {
                undocumented.push(format!("{op} ({file})"));
            }
        }
        assert!(undocumented.is_empty(), "registered routes not in CONTRACT_OPERATIONS: {undocumented:?}");
    }
}
