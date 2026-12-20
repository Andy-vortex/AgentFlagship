//! Model providers over HTTP: the connectivity test (`POST /api/providers/test`), the model calls
//! of API planners and reviewers (`call.rs`) and the balance probes of the quota view
//! (`balance.rs`). Mirrors packages/kernel/src/providers/provider-router.ts,
//! provider-test-request.ts and provider-endpoint.ts. Every request goes through `net::send`.

pub mod balance;
pub mod call;

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::net::{self, NetError, Request};

/// `PROVIDER_TEST_TIMEOUT_MS`: one deadline for the whole test.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(15);

pub const DEFAULT_OPENAI_FALLBACK_MODELS: [&str; 5] = ["gpt-4o", "gpt-4o-mini", "o3-mini", "deepseek-chat", "deepseek-reasoner"];
pub const DEFAULT_ANTHROPIC_MODELS: [&str; 4] =
    ["claude-sonnet-4-20250514", "claude-3-7-sonnet-20250219", "claude-3-5-sonnet-20241022", "claude-3-5-haiku-20241022"];

fn normalize_base(raw: &str, default: &str) -> String {
    let source = if raw.is_empty() { default } else { raw };
    let trimmed = source.trim().trim_end_matches('/');
    if trimmed.is_empty() { default.to_string() } else { trimmed.to_string() }
}

/// `normalizeOpenAIBaseUrl`: `…/v<digits>` stays, anything else gets `/v1`.
pub fn openai_base(raw: &str) -> String {
    let base = normalize_base(raw, "https://api.openai.com/v1");
    let tail = base.rsplit('/').next().unwrap_or_default();
    let versioned = tail.len() > 1 && tail.starts_with('v') && tail[1..].chars().all(|c| c.is_ascii_digit());
    if versioned && base.contains('/') { base } else { format!("{base}/v1") }
}

/// `normalizeAnthropicBaseUrl`.
pub fn anthropic_base(raw: &str) -> String {
    let base = normalize_base(raw, "https://api.anthropic.com");
    if base.ends_with("/v1") { base } else { format!("{base}/v1") }
}

/// What a test may use as its key (`planProviderTest`).
#[derive(Debug, PartialEq, Eq)]
pub enum TestPlan {
    Run { api_key: String },
    Answer(Value),
}

fn is_placeholder(key: &str) -> bool {
    key.is_empty() || key.contains("****")
}

/// The saved provider a connectivity test names.
#[derive(Debug, PartialEq, Eq)]
pub struct StoredProvider {
    pub base_url: String,
    /// The stored column holds a value. Whether a key is saved is read from there, not from what
    /// opens now (stage 1 ruling on XA, first item).
    pub saved: bool,
    /// The opened key; empty when none is saved or the saved one cannot be opened now (key file
    /// missing or replaced, value damaged).
    pub key: String,
}

/// The provider `id` as the connectivity test needs it.
pub fn stored_provider(
    conn: &rusqlite::Connection,
    secrets: &crate::secret::SecretBox,
    id: &str,
) -> rusqlite::Result<Option<StoredProvider>> {
    use rusqlite::OptionalExtension;
    let row = conn
        .query_row("SELECT base_url, api_key FROM providers WHERE id = ?", [id], |row| {
            Ok((row.get::<_, Option<String>>(0)?.unwrap_or_default(), row.get::<_, Option<String>>(1)?.unwrap_or_default()))
        })
        .optional()?;
    Ok(row.map(|(base_url, stored)| StoredProvider { base_url, saved: !stored.is_empty(), key: secrets.open_or_empty(id, &stored) }))
}

/// A saved key is reused only for the address it was saved with; `stored` is the saved provider
/// when the request names one. A saved key that cannot be opened is `API_KEY_REQUIRED` too.
pub fn plan_test(base_url: &str, typed_key: Option<&str>, stored: Option<StoredProvider>) -> TestPlan {
    if let Err(reason) = net::check_address(base_url) {
        return TestPlan::Answer(json!({ "ok": false, "message": reason, "error": "BASE_URL_NOT_ALLOWED" }));
    }
    let typed = typed_key.map(str::trim).unwrap_or_default();
    if !is_placeholder(typed) {
        return TestPlan::Run { api_key: typed.to_string() };
    }
    match stored {
        None | Some(StoredProvider { saved: false, .. }) => TestPlan::Run { api_key: String::new() },
        Some(StoredProvider { base_url: saved_url, key, .. }) => {
            if crate::repo::normalize_endpoint(&saved_url) != crate::repo::normalize_endpoint(base_url) {
                TestPlan::Answer(
                    json!({ "ok": false, "message": "Base URL 已更改，请重新填写 API Key 后再测试", "error": "API_KEY_REQUIRED" }),
                )
            } else if key.is_empty() {
                TestPlan::Answer(
                    json!({ "ok": false, "message": "已保存的 API Key 无法解密，请重新填写 API Key 后再测试", "error": "API_KEY_REQUIRED" }),
                )
            } else {
                TestPlan::Run { api_key: key }
            }
        }
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn model_ids(payload: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in payload["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).filter(|id| !id.is_empty()) {
        if !out.iter().any(|seen| seen == id) {
            out.push(id.to_string());
        }
    }
    out
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))
}

/// `testAndFetchModels`: list the models; where the list is not offered, one minimal call proves
/// the key. `kind` is the provider type.
pub async fn test_and_fetch_models(kind: &str, base_url: &str, api_key: &str, model: Option<&str>, timeout: Duration) -> Value {
    if api_key.trim().is_empty() {
        return json!({ "ok": false, "message": "未提供有效的 API Key", "error": "API Key is empty" });
    }
    let started = Instant::now();
    let deadline = started + timeout;
    if kind == "anthropic" {
        test_anthropic(base_url, api_key.trim(), model, started, deadline).await
    } else {
        test_openai(base_url, api_key.trim(), model, started, deadline).await
    }
}

async fn test_openai(raw: &str, key: &str, model: Option<&str>, started: Instant, deadline: Instant) -> Value {
    let base = openai_base(raw);
    let url = format!("{base}/models");
    let request =
        Request::get(&url, remaining(deadline)).header("authorization", format!("Bearer {key}")).header("content-type", "application/json");
    let failed =
        |e: NetError| json!({ "ok": false, "latencyMs": elapsed_ms(started), "message": "无法连接目标服务商接口", "error": e.to_string() });
    let answer = match net::send(request).await {
        Ok(answer) => answer,
        Err(e) => return failed(e),
    };
    if answer.ok() {
        let Some(payload) = answer.json() else {
            return failed(NetError::Connect("invalid json response body".into()));
        };
        let ids = model_ids(&payload);
        let models: Vec<String> = if ids.is_empty() { DEFAULT_OPENAI_FALLBACK_MODELS.iter().map(|s| s.to_string()).collect() } else { ids };
        let message = format!("连通成功，拉取到 {} 个可用模型", models.len());
        return json!({ "ok": true, "latencyMs": elapsed_ms(started), "models": models, "message": message });
    }
    if answer.status == 404 || answer.status == 405 {
        let probe = model.filter(|m| !m.is_empty()).unwrap_or("gpt-4o-mini");
        let request = call::ChatRequest {
            kind: call::Kind::OpenAi,
            base_url: raw,
            api_key: key,
            model: probe,
            system: None,
            prompt: "ping",
            max_tokens: 4,
        };
        let policy = crate::provider_retry::Policy { max_attempts: 1, total_timeout: remaining(deadline), ..Default::default() };
        return match call::complete(&request, &policy).await {
            Ok(_) => {
                let models: Vec<String> = match model.filter(|m| !m.is_empty()) {
                    Some(m) => vec![m.to_string()],
                    None => DEFAULT_OPENAI_FALLBACK_MODELS.iter().map(|s| s.to_string()).collect(),
                };
                json!({ "ok": true, "latencyMs": elapsed_ms(started), "models": models, "message": format!("连通成功（通过 {probe} 探针验证）") })
            }
            Err(e) => json!({ "ok": false, "latencyMs": elapsed_ms(started), "message": "无法连接目标服务商接口", "error": e.to_string() }),
        };
    }
    let text: String = answer.text().chars().take(300).collect();
    let error = if text.is_empty() { format!("HTTP {}", answer.status) } else { text };
    json!({ "ok": false, "latencyMs": elapsed_ms(started), "message": format!("服务端返回状态码 {}", answer.status), "error": error })
}

async fn test_anthropic(raw: &str, key: &str, model: Option<&str>, started: Instant, deadline: Instant) -> Value {
    let base = anthropic_base(raw);
    let url = format!("{base}/models");
    let request = Request::get(&url, remaining(deadline)).header("x-api-key", key).header("anthropic-version", "2023-06-01");
    let failed =
        |error: String| json!({ "ok": false, "latencyMs": elapsed_ms(started), "message": "Anthropic 服务商连通失败", "error": error });
    match net::send(request).await {
        Ok(answer) if answer.ok() => {
            let Some(payload) = answer.json() else { return failed("invalid json response body".into()) };
            let ids = model_ids(&payload);
            let models: Vec<String> = if ids.is_empty() { DEFAULT_ANTHROPIC_MODELS.iter().map(|s| s.to_string()).collect() } else { ids };
            let message = format!("Anthropic 接口连通成功，共 {} 个模型", models.len());
            json!({ "ok": true, "latencyMs": elapsed_ms(started), "models": models, "message": message })
        }
        Ok(_) => {
            let probe = model.filter(|m| !m.is_empty()).unwrap_or(DEFAULT_ANTHROPIC_MODELS[0]);
            let request = call::ChatRequest {
                kind: call::Kind::Anthropic,
                base_url: raw,
                api_key: key,
                model: probe,
                system: None,
                prompt: "ping",
                max_tokens: 4,
            };
            let policy = crate::provider_retry::Policy { max_attempts: 1, total_timeout: remaining(deadline), ..Default::default() };
            match call::complete(&request, &policy).await {
                Ok(_) => json!({
                    "ok": true, "latencyMs": elapsed_ms(started), "models": DEFAULT_ANTHROPIC_MODELS,
                    "message": format!("Anthropic 连通验证成功（模型 {probe}）"),
                }),
                Err(e) => failed(e.to_string()),
            }
        }
        Err(e) => failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::stub;

    #[test]
    fn base_urls_are_normalized_like_the_typescript_router() {
        assert_eq!(openai_base("http://127.0.0.1:9/v1/"), "http://127.0.0.1:9/v1");
        assert_eq!(openai_base("https://x.example/api/v3"), "https://x.example/api/v3");
        assert_eq!(openai_base("https://x.example/api"), "https://x.example/api/v1");
        assert_eq!(openai_base(""), "https://api.openai.com/v1");
        assert_eq!(anthropic_base("https://api.anthropic.com/"), "https://api.anthropic.com/v1");
        assert_eq!(anthropic_base("https://proxy.example/v1"), "https://proxy.example/v1");
    }

    #[test]
    fn a_saved_key_is_reused_only_for_its_own_address() {
        let saved = || Some(StoredProvider { base_url: "https://api.example.com/v1".into(), saved: true, key: "sk-saved".into() });
        assert_eq!(plan_test("https://api.example.com/v1/", Some("****"), saved()), TestPlan::Run { api_key: "sk-saved".into() });
        assert_eq!(plan_test("https://api.example.com/v1", Some("sk-typed"), saved()), TestPlan::Run { api_key: "sk-typed".into() });
        let TestPlan::Answer(moved) = plan_test("https://other.example.com/v1", None, saved()) else { panic!() };
        assert_eq!(moved["error"], "API_KEY_REQUIRED");
        let TestPlan::Answer(refused) = plan_test("http://example.invalid/v1", Some("k"), None) else { panic!() };
        assert_eq!(refused["error"], "BASE_URL_NOT_ALLOWED");
        assert_eq!(refused["ok"], false);
        assert_eq!(plan_test("https://a.example", None, None), TestPlan::Run { api_key: String::new() });
    }

    #[tokio::test]
    async fn the_test_lists_models_and_reports_failures() {
        let server = stub::start(vec![stub::Reply::json(200, r#"{"data":[{"id":"m1"},{"id":"m1"},{"id":"m2"}]}"#)]).await;
        let base = format!("{}/v1", server.base);
        let ok = test_and_fetch_models("openai-compatible", &base, "sk-test", None, TEST_TIMEOUT).await;
        assert_eq!(ok["ok"], true, "{ok}");
        assert_eq!(ok["models"], json!(["m1", "m2"]));
        let seen = server.requests.lock().unwrap().join("\n");
        assert!(seen.starts_with("GET /v1/models "), "{seen}");
        assert!(seen.to_ascii_lowercase().contains("authorization: bearer sk-test"));

        let denied = stub::start(vec![stub::Reply::json(401, r#"{"error":"bad key"}"#)]).await;
        let failed = test_and_fetch_models("openai-compatible", &denied.base, "sk-test", None, TEST_TIMEOUT).await;
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["message"], "服务端返回状态码 401");
        assert_eq!(failed["error"], r#"{"error":"bad key"}"#);

        let empty = test_and_fetch_models("openai-compatible", &denied.base, " ", None, TEST_TIMEOUT).await;
        assert_eq!(empty["message"], "未提供有效的 API Key");
    }

    #[tokio::test]
    async fn without_a_model_list_one_minimal_call_proves_the_key() {
        let server = stub::start(vec![
            stub::Reply::json(404, "{}"),
            stub::Reply::json(200, r#"{"choices":[{"message":{"content":"pong"},"finish_reason":"length"}]}"#),
        ])
        .await;
        let result = test_and_fetch_models("openai-compatible", &server.base, "sk", Some("probe-model"), TEST_TIMEOUT).await;
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["models"], json!(["probe-model"]));
        assert_eq!(result["message"], "连通成功（通过 probe-model 探针验证）");
        let requests = server.requests.lock().unwrap();
        assert!(requests[1].starts_with("POST /v1/chat/completions "), "{}", requests[1]);
    }

    #[tokio::test]
    async fn n15_test_and_fetch_models_enforces_single_total_deadline_across_fallback_probe() {
        let server = stub::start(vec![
            stub::Reply { delay_ms: 150, ..stub::Reply::json(404, "{}") },
            stub::Reply {
                delay_ms: 800,
                ..stub::Reply::json(200, r#"{"choices":[{"message":{"content":"pong"},"finish_reason":"length"}]}"#)
            },
        ])
        .await;
        let started = Instant::now();
        let result = test_and_fetch_models("openai-compatible", &server.base, "sk", Some("probe-model"), Duration::from_millis(300)).await;
        let elapsed = started.elapsed();
        assert_eq!(result["ok"], false, "fallback probe should time out within total deadline: {result}");
        assert!(elapsed < Duration::from_secs(1), "total elapsed {elapsed:?} exceeded single deadline");
    }
}
