//! The balance query of the quota view: what is left on an OpenRouter key, asked at OpenRouter's
//! documented key endpoint and nowhere else, with a 3.5 s limit. It sends the user's key, so the
//! user can switch it off (`repo::balance_query`, asked by `quota::refresh_providers` before every
//! query). Failures are silent, as in the TypeScript kernel; its DeepSeek query is gone, because
//! nothing used the answer.

use std::time::Duration;

use serde_json::Value;

use crate::net::{self, Request};

pub const QUERY_TIMEOUT: Duration = Duration::from_millis(3500);
/// <https://openrouter.ai/docs/api-reference/limits>
pub const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";

#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    pub label: String,
    pub percent: f64,
}

/// What OpenRouter said about a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Left(Balance),
    /// The key has no limit (any more), so an earlier balance is no longer true.
    NoLimit,
}

/// `clampPercent`.
fn clamp_percent(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    ((value * 10.0).round() / 10.0).clamp(0.0, 100.0)
}

/// Whether a provider at this address is asked for its balance: only one on (or under)
/// openrouter.ai. The settings page tells the user by the same rule (`asksBalance` in
/// packages/ui/src/utils/balanceQuery.ts).
pub fn asks(base_url: &str) -> bool {
    let host = reqwest::Url::parse(base_url.trim()).ok().and_then(|url| url.host_str().map(str::to_ascii_lowercase));
    host.is_some_and(|host| host == "openrouter.ai" || host.ends_with(".openrouter.ai"))
}

/// OpenRouter's answer about a key; none when it does not say what the limit is.
fn openrouter_answer(payload: &Value) -> Option<Answer> {
    let info = &payload["data"];
    if info.get("limit").is_some_and(Value::is_null) {
        return Some(Answer::NoLimit);
    }
    let limit = info["limit"].as_f64().filter(|l| *l > 0.0)?;
    let remaining = info["limit_remaining"].as_f64().unwrap_or_else(|| (limit - info["usage"].as_f64().unwrap_or(0.0)).max(0.0));
    Some(Answer::Left(Balance { label: format!("${remaining:.2}"), percent: clamp_percent(remaining / limit * 100.0) }))
}

/// Asks `url` ([`OPENROUTER_KEY_URL`]; a stand-in in tests) what is left on `api_key`.
pub async fn query(url: &str, api_key: &str) -> Option<Answer> {
    let request =
        Request::get(url, QUERY_TIMEOUT).header("authorization", format!("Bearer {api_key}")).header("accept", "application/json");
    let answer = net::send(request).await.ok().filter(net::Answer::ok)?;
    openrouter_answer(&answer.json()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn balances_read_like_the_typescript_tracker() {
        let left = |label: &str, percent| Some(Answer::Left(Balance { label: label.into(), percent }));
        assert_eq!(openrouter_answer(&json!({"data":{"limit":10.0,"usage":2.5}})), left("$7.50", 75.0));
        assert_eq!(openrouter_answer(&json!({"data":{"limit":10.0,"limit_remaining":1.0,"usage":2.5}})), left("$1.00", 10.0));
        assert_eq!(openrouter_answer(&json!({"data":{"limit":null,"limit_remaining":null,"usage":2.5}})), Some(Answer::NoLimit));
        for unknown in [json!({}), json!({"data": null}), json!({"data": {}}), json!({"data": {"limit": "10"}})] {
            assert_eq!(openrouter_answer(&unknown), None, "{unknown}");
        }
        assert_eq!(clamp_percent(33.333), 33.3);
        assert_eq!(clamp_percent(f64::NAN), 0.0);
    }

    #[test]
    fn only_a_provider_on_openrouter_is_asked() {
        for yes in ["https://openrouter.ai/api/v1", " https://OpenRouter.ai/api/v1 ", "https://eu.openrouter.ai/v1"] {
            assert!(asks(yes), "{yes}");
        }
        for no in [
            "https://api.deepseek.com/v1",
            "https://openrouter.ai.example.net/v1",
            "https://notopenrouter.ai/v1",
            "https://example.com/openrouter.ai",
            "http://127.0.0.1:9/v1",
            "openrouter.ai",
            "",
        ] {
            assert!(!asks(no), "{no}");
        }
    }
}

#[cfg(test)]
#[path = "balance_tests.rs"]
mod query_tests;
