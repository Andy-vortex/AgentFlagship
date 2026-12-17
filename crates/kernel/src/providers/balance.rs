//! Balance probes of the quota view (`probeProviderBalance` of model-quota-tracker.ts): DeepSeek's
//! `/user/balance` and OpenRouter's key endpoint, each only for a provider whose own address is on
//! that service, with a 3.5 s limit. Failures are silent, as in the TypeScript kernel.

use std::time::Duration;

use serde_json::Value;

use crate::net::{self, Request};

pub const PROBE_TIMEOUT: Duration = Duration::from_millis(3500);

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Balance {
    pub label: Option<String>,
    pub percent: Option<f64>,
}

/// `clampPercent`.
pub fn clamp_percent(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    ((value * 10.0).round() / 10.0).clamp(0.0, 100.0)
}

/// The host of a provider address when it is on (or under) `domain`. The TypeScript kernel tests
/// `origin.includes(domain)`; this is the stricter host match (a difference in the list).
fn host_on(base: &str, domain: &str) -> Option<String> {
    let url = reqwest::Url::parse(base.trim()).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    (host == domain || host.ends_with(&format!(".{domain}"))).then(|| url.origin().ascii_serialization())
}

fn two_places(value: f64) -> String {
    format!("{value:.2}")
}

/// DeepSeek's answer to a label.
pub fn deepseek_label(payload: &Value) -> Option<String> {
    let first = payload["balance_infos"].get(0)?;
    let total = first["total_balance"].as_str().filter(|t| !t.is_empty())?;
    let currency = first["currency"].as_str();
    let symbol = match currency {
        Some("CNY") => "¥".to_string(),
        Some("USD") => "$".to_string(),
        other => format!("{} ", other.unwrap_or_default()),
    };
    Some(match total.trim().parse::<f64>() {
        Ok(n) if n.is_finite() => format!("{symbol}{}", two_places(n)),
        _ => format!("{symbol}{total}"),
    })
}

/// OpenRouter's key answer to a balance.
pub fn openrouter_balance(payload: &Value) -> Option<Balance> {
    let info = &payload["data"];
    let limit = info["limit"].as_f64().filter(|l| *l > 0.0)?;
    let remaining = info["limit_remaining"].as_f64().unwrap_or_else(|| (limit - info["usage"].as_f64().unwrap_or(0.0)).max(0.0));
    Some(Balance { label: Some(format!("${}", two_places(remaining))), percent: Some(clamp_percent(remaining / limit * 100.0)) })
}

pub async fn probe(base_url: &str, api_key: &str) -> Option<Balance> {
    if base_url.trim().is_empty() || api_key.is_empty() {
        return None;
    }
    if let Some(origin) = host_on(base_url, "deepseek.com") {
        let url = format!("{origin}/user/balance");
        let request =
            Request::get(&url, PROBE_TIMEOUT).header("authorization", format!("Bearer {api_key}")).header("accept", "application/json");
        if let Ok(answer) = net::send(request).await
            && answer.ok()
            && let Some(label) = answer.json().as_ref().and_then(deepseek_label)
        {
            return Some(Balance { label: Some(label), percent: None });
        }
    }
    if host_on(base_url, "openrouter.ai").is_some() {
        let request = Request::get("https://openrouter.ai/api/v1/auth/key", PROBE_TIMEOUT)
            .header("authorization", format!("Bearer {api_key}"))
            .header("accept", "application/json");
        if let Ok(answer) = net::send(request).await
            && answer.ok()
        {
            return answer.json().as_ref().and_then(openrouter_balance);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn balances_read_like_the_typescript_tracker() {
        assert_eq!(deepseek_label(&json!({"balance_infos":[{"currency":"CNY","total_balance":"12.5"}]})).unwrap(), "¥12.50");
        assert_eq!(deepseek_label(&json!({"balance_infos":[{"currency":"EUR","total_balance":"x"}]})).unwrap(), "EUR x");
        assert!(deepseek_label(&json!({"balance_infos":[]})).is_none());
        let b = openrouter_balance(&json!({"data":{"limit":10.0,"usage":2.5}})).unwrap();
        assert_eq!(b.label.as_deref(), Some("$7.50"));
        assert_eq!(b.percent, Some(75.0));
        assert!(openrouter_balance(&json!({"data":{"limit":null}})).is_none());
        assert_eq!(clamp_percent(33.333), 33.3);
        assert_eq!(clamp_percent(f64::NAN), 0.0);
    }

    #[test]
    fn probes_go_only_to_the_services_own_hosts() {
        assert!(host_on("https://api.deepseek.com/v1", "deepseek.com").is_some());
        assert!(host_on("https://deepseek.com.example.net/v1", "deepseek.com").is_none());
        assert!(host_on("https://openrouter.ai/api/v1", "openrouter.ai").is_some());
        assert!(host_on("http://127.0.0.1:9/v1", "openrouter.ai").is_none());
    }
}
