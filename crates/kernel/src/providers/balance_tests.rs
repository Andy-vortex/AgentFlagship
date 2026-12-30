//! The balance query through the kernel's own routes, with a stub server in OpenRouter's place that
//! counts what reaches it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::net::stub::{self, Reply, Stub};
use crate::orchestrator::exit_confirm::test_state_in;
use crate::server::Shared;
use crate::{quota, repo, util};

/// Like no key the log knows how to mask (logging::redact): one that is logged is seen.
const KEY: &str = "openrouter.balance.test.key";
/// Only keeps a broken test from hanging; it says nothing about how fast the product is.
const HANG_GUARD: Duration = Duration::from_secs(60);

struct Kernel {
    state: Shared,
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Kernel {
    async fn start(dir: &std::path::Path, openrouter: &Stub) -> Kernel {
        let state = test_state_in(dir, crate::pty::PtyManager::new);
        state.quotas.ask_balances_at(format!("{}/api/v1/key", openrouter.base));
        let app = crate::routes::api(axum::Router::new()).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Kernel { state, base, client: reqwest::Client::builder().no_proxy().build().unwrap(), server }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let request = self.client.request(method, format!("{}{path}", self.base)).body(body.to_string());
        let answer = request.header("content-type", "application/json").send().await.unwrap();
        (answer.status().as_u16(), serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap())
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.call(method, path, body).await;
        assert_eq!(status, 200, "{method} {path}: {answer}");
        assert!(!answer.to_string().contains(KEY), "{method} {path} answers with the key");
        answer
    }

    async fn add_member(&self, name: &str, base_url: &str) -> (String, String) {
        let provider =
            json!({"name": name, "type": "openai-compatible", "baseUrl": base_url, "apiKey": KEY, "models": ["m"], "selectedModel": "m"});
        let provider = self.ok("POST", "/api/providers", provider).await["provider"]["id"].as_str().unwrap().to_string();
        let member = json!({"name": name, "displayName": name, "providerId": provider, "modelId": "m"});
        let member = self.ok("POST", "/api/custom-agents", member).await["customAgent"]["id"].as_str().unwrap().to_string();
        (provider, member)
    }

    fn stop(self) {
        self.server.abort();
        self.state.db.close();
    }
}

fn asked(stub: &Stub) -> usize {
    stub.requests.lock().unwrap().len()
}

fn balance_of(state: &Shared, member: &str) -> (Option<String>, Option<String>) {
    let quota = state.quotas.quota(member).unwrap();
    let text = |key: &str| quota[key].as_str().map(str::to_string);
    (text("source"), text("remainingLabel"))
}

fn is(source: &str, label: Option<&str>) -> (Option<String>, Option<String>) {
    (Some(source.into()), label.map(str::to_string))
}

/// Everything that refreshes the providers, but the rescan of the tools (it would start the ones
/// installed on this machine): that is `refresh_all`, called here as the route does.
async fn everything_that_asks(kernel: &Kernel, provider: &str, member: &str) -> usize {
    let edit = json!({"id": provider, "name": "or", "type": "openai-compatible", "baseUrl": "https://openrouter.ai/api/v1", "apiKey": ""});
    kernel.ok("POST", "/api/providers", edit).await;
    let edit = json!({"id": member, "name": "or", "displayName": "or", "providerId": provider, "modelId": "m"});
    kernel.ok("POST", "/api/custom-agents", edit).await;
    let other = json!({"name": "gone", "type": "openai-compatible", "baseUrl": "https://openrouter.ai/api/v1", "apiKey": KEY});
    let other = kernel.ok("POST", "/api/providers", other).await["provider"]["id"].as_str().unwrap().to_string();
    kernel.ok("DELETE", &format!("/api/providers/{other}"), Value::Null).await;
    kernel.ok("POST", "/api/local-relays/import", json!({"relayId": "cc-switch", "channelId": "ch1"})).await;
    kernel.ok("POST", "/api/agents/quota/refresh", Value::Null).await;
    quota::refresh_all(&kernel.state).await.unwrap();
    quota::refresh_providers_logged(kernel.state.clone()).await;
    8
}

fn relay_channel(home: &std::path::Path) {
    let path = crate::relays::ccswitch::db_path(home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, settings_config TEXT, is_current INTEGER);
           INSERT INTO providers VALUES ('ch1', 'claude', 'Ch', '{"env":{"ANTHROPIC_BASE_URL":"https://openrouter.ai/api/v1","ANTHROPIC_AUTH_TOKEN":"cc-secret"}}', 1);"#,
    )
    .unwrap();
}

#[tokio::test]
async fn the_switch_decides_whether_openrouter_is_ever_asked() {
    let dir = util::test_dir("balance-switch");
    relay_channel(&dir);
    let stub = stub::start(vec![Reply::json(200, r#"{"data":{"limit":10,"limit_remaining":2.5}}"#)]).await;
    let kernel = Kernel::start(&dir, &stub).await;
    kernel.state.db.call(|conn| repo::set_source_granted(conn, "cc-switch", true)).await.unwrap();
    assert_eq!(kernel.ok("GET", "/api/providers/balance-query", Value::Null).await, json!({"enabled": true}));

    // DeepSeek is not asked, and what the user has there is not sent to OpenRouter either.
    let (_, deepseek) = kernel.add_member("ds", "https://api.deepseek.com/v1").await;
    assert_eq!(asked(&stub), 0);
    assert_eq!(balance_of(&kernel.state, &deepseek), is("session-budget", None));

    // A provider no member uses is not asked; from its first member on it is, once by each refresh.
    let (provider, member) = kernel.add_member("or", "https://openrouter.ai/api/v1").await;
    assert_eq!(asked(&stub), 1);
    let request = stub.requests.lock().unwrap()[0].to_lowercase();
    assert!(request.starts_with("get /api/v1/key http/1.1"), "{request}");
    assert_eq!(request.matches(KEY).count(), 1, "the key is in the authorization header alone");
    assert!(request.contains(&format!("authorization: bearer {KEY}")), "{request}");
    assert_eq!(balance_of(&kernel.state, &member), is("live-api", Some("$2.50")));
    let times = everything_that_asks(&kernel, &provider, &member).await;
    assert_eq!(asked(&stub), 1 + times);

    // Nothing of all this is logged with the key, whatever the answer was.
    let lines = serde_json::Value::from(crate::logging::taken_for_test()).to_string();
    assert!(!lines.contains(KEY) && !lines.contains("cc-secret"), "the key is in the log: {lines}");

    // Off: the balance known so far goes, and nothing asks any more.
    assert_eq!(kernel.ok("PUT", "/api/providers/balance-query", json!({"enabled": false})).await, json!({"enabled": false}));
    assert_eq!(balance_of(&kernel.state, &member), is("session-budget", None));
    everything_that_asks(&kernel, &provider, &member).await;
    assert_eq!(asked(&stub), 1 + times, "asked although switched off");

    // It stays off for the next start.
    kernel.stop();
    let kernel = Kernel::start(&dir, &stub).await;
    quota::refresh_providers_logged(kernel.state.clone()).await;
    assert_eq!(kernel.ok("GET", "/api/providers/balance-query", Value::Null).await, json!({"enabled": false}));
    assert_eq!(asked(&stub), 1 + times);

    // What is no answer to the question changes nothing.
    for body in [json!({}), json!({"enabled": "true"}), json!({"enabled": null}), json!([true])] {
        let (status, answer) = kernel.call("PUT", "/api/providers/balance-query", body).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("INVALID_BALANCE_QUERY")));
    }
    assert_eq!(kernel.ok("GET", "/api/providers/balance-query", Value::Null).await, json!({"enabled": false}));
    // Nor does a stored value nobody can read.
    let broken = "UPDATE app_settings SET value_json = '{' WHERE key = 'provider_balance_query'";
    assert_eq!(kernel.state.db.call(move |conn| Ok(conn.execute(broken, [])?)).await.unwrap(), 1);
    assert!(!kernel.state.db.call(|conn| repo::balance_query(conn)).await.unwrap());

    // On again: asked at once.
    kernel.ok("PUT", "/api/providers/balance-query", json!({"enabled": true})).await;
    assert_eq!(asked(&stub), 2 + times);
    assert_eq!(balance_of(&kernel.state, &member), is("live-api", Some("$2.50")));
    kernel.stop();
}

/// Whatever comes back, the key is in no log line, also where the answer repeats it.
#[tokio::test]
async fn an_answer_that_says_nothing_keeps_the_balance_and_no_limit_drops_it_and_no_key_is_logged() {
    let dir = util::test_dir("balance-answers");
    let echo = format!(r#"{{"error":"no such key {KEY}"}}"#);
    let answers = [
        (200, r#"{"data":{"limit":10,"limit_remaining":0}}"#.to_string(), Some("$0.00")),
        (401, echo.clone(), Some("$0.00")),
        (500, echo.clone(), Some("$0.00")),
        (200, echo, Some("$0.00")),
        (200, format!("not JSON {KEY}"), Some("$0.00")),
        (200, r#"{"data":{"limit":null,"limit_remaining":null,"usage":10}}"#.to_string(), None),
    ];
    let stub = stub::start(answers.iter().map(|(status, body, _)| Reply::json(*status, body)).collect()).await;
    let kernel = Kernel::start(&dir, &stub).await;
    crate::logging::warn("test", "is seen", json!({"key": KEY}));
    assert!(serde_json::Value::from(crate::logging::taken_for_test()).to_string().contains(KEY), "a logged key would be seen here");
    let (_, member) = kernel.add_member("or", "https://openrouter.ai/api/v1").await;
    for (i, (status, body, label)) in answers.iter().enumerate() {
        if i > 0 {
            kernel.ok("POST", "/api/agents/quota/refresh", Value::Null).await;
        }
        assert_eq!(asked(&stub), i + 1);
        let source = if label.is_some() { "live-api" } else { "session-budget" };
        assert_eq!(balance_of(&kernel.state, &member), is(source, *label), "{status} {body}");
    }
    let lines = serde_json::Value::from(crate::logging::taken_for_test()).to_string();
    assert!(!lines.contains(KEY), "the key is in the log: {lines}");
    kernel.stop();
}

#[tokio::test]
async fn switching_off_while_a_query_is_under_way_sends_no_other_and_keeps_no_balance() {
    let dir = util::test_dir("balance-under-way");
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let mut held = Reply::json(200, r#"{"data":{"limit":10,"limit_remaining":0}}"#);
    held.gate = Some(gate.clone());
    let stub = stub::start(vec![held]).await;
    let kernel = Kernel::start(&dir, &stub).await;
    // Two providers with a member each, put in place with nobody asking.
    kernel.ok("PUT", "/api/providers/balance-query", json!({"enabled": false})).await;
    let (_, first) = kernel.add_member("one", "https://openrouter.ai/api/v1").await;
    let (_, second) = kernel.add_member("two", "https://openrouter.ai/api/v1").await;
    kernel.state.db.call(|conn| repo::save_balance_query(conn, true)).await.unwrap();
    assert_eq!(asked(&stub), 0);

    let refresh = async {
        let state = kernel.state.clone();
        tokio::spawn(async move { quota::refresh_providers(&state).await.unwrap() }).await.unwrap();
    };
    let switch_off = async {
        while asked(&stub) == 0 {
            tokio::task::yield_now().await;
        }
        let let_through = AtomicBool::new(false);
        let answered = async {
            kernel.ok("PUT", "/api/providers/balance-query", json!({"enabled": false})).await;
            assert!(let_through.load(Ordering::SeqCst), "said to be off with a query still on its way");
        };
        let let_go = async {
            while kernel.state.db.call(|conn| repo::balance_query(conn)).await.unwrap() {
                tokio::task::yield_now().await;
            }
            // Time enough for an answer that waits for nothing; none may come before the query is through.
            for _ in 0..100 {
                kernel.ok("GET", "/api/providers/balance-query", Value::Null).await;
            }
            let_through.store(true, Ordering::SeqCst);
            gate.add_permits(9);
        };
        tokio::join!(answered, let_go);
        // Switched off for the user from here on.
        assert_eq!(asked(&stub), 1);
    };
    tokio::time::timeout(HANG_GUARD, async { tokio::join!(refresh, switch_off) }).await.expect("the refreshes end");
    assert_eq!(asked(&stub), 1, "the second provider was asked although switched off by then");
    for member in [first, second] {
        assert_eq!(balance_of(&kernel.state, &member), is("session-budget", None));
    }
    kernel.stop();
}
