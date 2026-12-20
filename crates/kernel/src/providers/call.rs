//! One model call to a provider (OpenAI-compatible `chat/completions` or Anthropic `messages`),
//! without streaming, with the failure policy of `provider_retry` (audit item P1-14):
//! - every attempt has a connect and a total time limit, and all attempts share one deadline;
//! - `401`/`403` and other client errors are never retried;
//! - `408`/`429`/`5xx` and connection failures are retried with exponential backoff and jitter,
//!   honouring `Retry-After` within the cap, a bounded number of times;
//! - the finish reason is read, so an answer cut off by the output limit is reported as
//!   [`Finish::Truncated`] and callers never take it as complete.
//!
//! The TypeScript kernel calls the AI SDK with `maxRetries: 1` and does not look at the finish
//! reason (open-questions.md, "Rust kernel differences").

use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::net::{self, NetError, Request};
use crate::provider_retry::{self, Decision, Failure, Finish, GiveUp, Policy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    OpenAi,
    Anthropic,
}

impl Kind {
    /// The `providers.type` column.
    #[allow(dead_code)] // The API planner and reviewer use it (next step of this stage).
    pub fn of(provider_type: &str) -> Kind {
        if provider_type == "anthropic" { Kind::Anthropic } else { Kind::OpenAi }
    }
}

pub struct ChatRequest<'a> {
    pub kind: Kind,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub model: &'a str,
    pub system: Option<&'a str>,
    pub prompt: &'a str,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub finish: Finish,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    /// Prompt tokens the provider served from its cache, when it reported more than 0
    /// (`extractCachedPromptTokens`).
    pub cached_prompt_tokens: Option<u64>,
    /// Response headers in lower case (rate-limit figures for the quota view).
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The address breaks the endpoint rules.
    Refused(&'static str),
    /// The provider answered with an error status; `body` is at most 300 characters.
    Status { status: u16, body: String, reason: GiveUp },
    /// No answer: connection failure or time limit, after the retries the policy allows.
    Transport { error: String, reason: GiveUp },
    /// A success status whose body is not a chat answer.
    Malformed,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Refused(m) => f.write_str(m),
            CallError::Status { status, body, .. } if body.is_empty() => write!(f, "HTTP {status}"),
            CallError::Status { status, body, .. } => write!(f, "HTTP {status}: {body}"),
            CallError::Transport { error, .. } => f.write_str(error),
            CallError::Malformed => f.write_str("Invalid JSON response"),
        }
    }
}

fn body_of(request: &ChatRequest) -> Value {
    match request.kind {
        Kind::OpenAi => {
            let mut messages = Vec::new();
            if let Some(system) = request.system {
                messages.push(json!({ "role": "system", "content": system }));
            }
            messages.push(json!({ "role": "user", "content": request.prompt }));
            json!({ "model": request.model, "messages": messages, "max_tokens": request.max_tokens })
        }
        Kind::Anthropic => {
            let mut body = json!({
                "model": request.model,
                "max_tokens": request.max_tokens,
                "messages": [{ "role": "user", "content": request.prompt }],
            });
            if let Some(system) = request.system {
                body["system"] = json!(system);
            }
            body
        }
    }
}

/// A success body: text, finish reason, prompt and completion tokens.
pub type Parsed = (String, Option<String>, Option<u64>, Option<u64>);

/// Reads a success body into a completion.
pub fn parse(kind: Kind, body: &Value) -> Option<Parsed> {
    match kind {
        Kind::OpenAi => {
            let choice = body["choices"].get(0)?;
            let text = match &choice["message"]["content"] {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
                _ => return None,
            };
            let reason = choice["finish_reason"].as_str().map(str::to_string);
            Some((text, reason, body["usage"]["prompt_tokens"].as_u64(), body["usage"]["completion_tokens"].as_u64()))
        }
        Kind::Anthropic => {
            let parts = body["content"].as_array()?;
            let text = parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect();
            let reason = body["stop_reason"].as_str().map(str::to_string);
            Some((text, reason, body["usage"]["input_tokens"].as_u64(), body["usage"]["output_tokens"].as_u64()))
        }
    }
}

/// The prompt tokens a success body reports as served from the provider's cache: OpenAI's
/// `usage.prompt_tokens_details.cached_tokens`, Anthropic's `usage.cache_read_input_tokens`;
/// none when absent or 0.
pub fn cached_tokens(kind: Kind, body: &Value) -> Option<u64> {
    let usage = &body["usage"];
    let n = match kind {
        Kind::OpenAi => usage["prompt_tokens_details"]["cached_tokens"].as_f64(),
        Kind::Anthropic => usage["cache_read_input_tokens"].as_f64(),
    };
    n.filter(|n| n.is_finite() && *n > 0.0).map(|n| n.round() as u64)
}

fn endpoint(request: &ChatRequest) -> String {
    match request.kind {
        Kind::OpenAi => format!("{}/chat/completions", super::openai_base(request.base_url)),
        Kind::Anthropic => format!("{}/messages", super::anthropic_base(request.base_url)),
    }
}

fn jitter() -> f64 {
    let bytes = crate::util::random_bytes::<4>();
    f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX)
}

/// Sends the request, retrying as `policy` allows. `Ok` carries the finish reason; a truncated
/// answer is `Ok` with [`Finish::Truncated`] and must be handled by the caller.
pub async fn complete(request: &ChatRequest<'_>, policy: &Policy) -> Result<Completion, CallError> {
    let url = endpoint(request);
    net::check_address(&url).map_err(CallError::Refused)?;
    let body = serde_json::to_vec(&body_of(request)).unwrap_or_default();
    let started = Instant::now();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut http = Request::post_json(&url, body.clone(), policy.attempt_timeout(started.elapsed()).max(Duration::from_millis(1)));
        http.connect_timeout = policy.connect_timeout.min(http.total_timeout);
        http = match request.kind {
            Kind::OpenAi => http.header("authorization", format!("Bearer {}", request.api_key)),
            Kind::Anthropic => http.header("x-api-key", request.api_key).header("anthropic-version", "2023-06-01"),
        };
        let (failure, retry_after, last) = match net::send(http).await {
            Ok(answer) if answer.ok() => {
                let reply = answer.json().ok_or(CallError::Malformed)?;
                let (text, reason, prompt_tokens, completion_tokens) = parse(request.kind, &reply).ok_or(CallError::Malformed)?;
                return Ok(Completion {
                    text,
                    finish: provider_retry::finish(reason.as_deref()),
                    prompt_tokens,
                    completion_tokens,
                    cached_prompt_tokens: cached_tokens(request.kind, &reply),
                    headers: answer.headers,
                });
            }
            Ok(answer) => {
                let wait = answer.header("retry-after").and_then(|v| provider_retry::retry_after(v, SystemTime::now()));
                let text: String = answer.text().chars().take(300).collect();
                (Failure::Status(answer.status), wait, Err((answer.status, text)))
            }
            Err(NetError::Refused(m)) => return Err(CallError::Refused(m)),
            Err(NetError::Timeout) => (Failure::Timeout, None, Ok(NetError::Timeout.to_string())),
            Err(e) => (Failure::Connect, None, Ok(e.to_string())),
        };
        let decision = policy.decide(attempt, failure, retry_after, started.elapsed(), jitter());
        crate::logging::warn(
            "PROVIDER",
            "模型服务请求失败",
            provider_retry::log_retry(
                &crate::repo::normalize_endpoint(request.base_url),
                attempt,
                failure,
                decision,
                &[request.api_key.to_string()],
            ),
        );
        match decision {
            Decision::Retry(wait) => tokio::time::sleep(wait).await,
            Decision::Stop(reason) => {
                return Err(match last {
                    Err((status, body)) => CallError::Status { status, body, reason },
                    Ok(error) => CallError::Transport { error, reason },
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::stub::{self, Reply};

    fn fast() -> Policy {
        Policy {
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(200),
            total_timeout: Duration::from_secs(10),
            ..Policy::default()
        }
    }

    fn request<'a>(kind: Kind, base: &'a str) -> ChatRequest<'a> {
        ChatRequest { kind, base_url: base, api_key: "sk-table", model: "m", system: Some("sys"), prompt: "hi", max_tokens: 64 }
    }

    const OK: &str =
        r#"{"choices":[{"message":{"content":"done"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#;

    /// One row per case: the stub's replies, the number of requests expected, and the outcome.
    #[tokio::test]
    async fn failure_table() {
        struct Row {
            name: &'static str,
            replies: Vec<Reply>,
            requests: usize,
            outcome: Result<Finish, (Option<u16>, GiveUp)>,
        }
        let rows = vec![
            Row { name: "success", replies: vec![Reply::json(200, OK)], requests: 1, outcome: Ok(Finish::Complete) },
            Row {
                name: "cut off by the length limit",
                replies: vec![Reply::json(200, r#"{"choices":[{"message":{"content":"par"},"finish_reason":"length"}]}"#)],
                requests: 1,
                outcome: Ok(Finish::Truncated),
            },
            Row { name: "401 never retried", replies: vec![Reply::json(401, "{}")], requests: 1, outcome: Err((Some(401), GiveUp::Auth)) },
            Row { name: "403 never retried", replies: vec![Reply::json(403, "{}")], requests: 1, outcome: Err((Some(403), GiveUp::Auth)) },
            Row {
                name: "400 never retried",
                replies: vec![Reply::json(400, "{}")],
                requests: 1,
                outcome: Err((Some(400), GiveUp::Request)),
            },
            Row {
                name: "429 then success",
                replies: vec![Reply::json(429, "{}").with_header("retry-after", "0"), Reply::json(200, OK)],
                requests: 2,
                outcome: Ok(Finish::Complete),
            },
            Row {
                name: "503 twice then success",
                replies: vec![Reply::json(503, "{}"), Reply::json(502, "{}"), Reply::json(200, OK)],
                requests: 3,
                outcome: Ok(Finish::Complete),
            },
            Row {
                name: "5xx until the cap",
                replies: vec![Reply::json(500, "{}")],
                requests: 4,
                outcome: Err((Some(500), GiveUp::Attempts)),
            },
            Row {
                name: "Retry-After over the cap",
                replies: vec![Reply::json(429, "{}").with_header("retry-after", "3600")],
                requests: 1,
                outcome: Err((Some(429), GiveUp::RetryAfterTooLong)),
            },
        ];
        for row in rows {
            let server = stub::start(row.replies).await;
            let result = complete(&request(Kind::OpenAi, &server.base), &fast()).await;
            let seen = server.requests.lock().unwrap().len();
            assert_eq!(seen, row.requests, "{}: requests", row.name);
            match (result, row.outcome) {
                (Ok(c), Ok(finish)) => assert_eq!(c.finish, finish, "{}", row.name),
                (Err(CallError::Status { status, reason, .. }), Err((Some(s), r))) => {
                    assert_eq!((status, reason), (s, r), "{}", row.name);
                }
                (other, expected) => panic!("{}: {other:?} vs {expected:?}", row.name),
            }
        }
    }

    #[tokio::test]
    async fn timeouts_and_refused_addresses() {
        let slow = stub::start(vec![Reply { delay_ms: 3000, ..Reply::json(200, OK) }]).await;
        let policy = Policy { total_timeout: Duration::from_millis(400), ..fast() };
        let started = Instant::now();
        let error = complete(&request(Kind::OpenAi, &slow.base), &policy).await.unwrap_err();
        assert!(matches!(error, CallError::Transport { .. }), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(2));

        let refused = complete(&request(Kind::OpenAi, "http://example.invalid"), &fast()).await.unwrap_err();
        assert_eq!(refused, CallError::Refused(net::SCHEME_NOT_ALLOWED));
        let creds = complete(&request(Kind::OpenAi, "https://u:p@example.invalid"), &fast()).await.unwrap_err();
        assert_eq!(creds, CallError::Refused(net::CREDENTIALS_IN_URL));
    }

    #[tokio::test]
    async fn anthropic_answers_and_request_shape() {
        let server = stub::start(vec![Reply::json(
            200,
            r#"{"content":[{"type":"text","text":"a"},{"type":"thinking","thinking":"x"},{"type":"text","text":"b"}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"output_tokens":9}}"#,
        )])
        .await;
        let c = complete(&request(Kind::Anthropic, &server.base), &fast()).await.unwrap();
        assert_eq!(c.text, "ab");
        assert_eq!(c.finish, Finish::Truncated);
        assert_eq!((c.prompt_tokens, c.completion_tokens), (Some(5), Some(9)));
        let raw = server.requests.lock().unwrap()[0].clone();
        assert!(raw.starts_with("POST /v1/messages "), "{raw}");
        assert!(raw.contains("x-api-key: sk-table"));
        assert!(raw.contains(r#""system":"sys""#));
    }

    #[test]
    fn cached_prompt_tokens_are_read_from_either_usage_shape() {
        let openai = json!({"usage": {"prompt_tokens": 9, "prompt_tokens_details": {"cached_tokens": 4}}});
        assert_eq!(cached_tokens(Kind::OpenAi, &openai), Some(4));
        let anthropic = json!({"usage": {"input_tokens": 9, "cache_read_input_tokens": 6}});
        assert_eq!(cached_tokens(Kind::Anthropic, &anthropic), Some(6));
        assert_eq!(cached_tokens(Kind::OpenAi, &json!({"usage": {"prompt_tokens_details": {"cached_tokens": 0}}})), None);
        assert_eq!(cached_tokens(Kind::OpenAi, &anthropic), None);
        assert_eq!(cached_tokens(Kind::Anthropic, &json!({})), None);
    }
}
