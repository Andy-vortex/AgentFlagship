//! Unit prices and measured usage of model calls (`snapshotRate`, `measure`, `classifyUsage` of
//! accounting.ts, `AF_UNIT_PRICES`).
//!
//! `AF_UNIT_PRICES` is a JSON object `{ "<provider id>": { "<model>": { asOf, currency,
//! inputPerMillion, outputPerMillion } } }`. A rate is taken only when it is complete and
//! plausible: `asOf` is a real calendar date no later than today, the currency is USD or CNY and
//! both prices are finite numbers in `[0, 1e9)`. The kernel reads it; it is never passed to workers
//! (process/env.rs).

use serde_json::{Value, json};

use crate::orchestrator::routing::js_number;

/// The environment variable with the unit price table.
pub const UNIT_PRICES_ENV: &str = "AF_UNIT_PRICES";

/// `snapshotRate`: the unit rate of `model` at `provider`, as `AF_UNIT_PRICES` gives it now.
pub fn snapshot_rate(provider: Option<&str>, model: &str) -> Option<Value> {
    let table = std::env::var(UNIT_PRICES_ENV).ok()?;
    rate_from(&table, provider?, model, crate::util::now_ms())
}

/// [`snapshot_rate`] on a given table and clock.
pub fn rate_from(table: &str, provider: &str, model: &str, now_ms: i64) -> Option<Value> {
    if provider.is_empty() || table.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(table).ok()?;
    let r = parsed.get(provider)?.get(model)?;
    let as_of = r.get("asOf")?.as_str()?;
    if !valid_day(as_of, now_ms) {
        return None;
    }
    let currency = r.get("currency")?.as_str()?;
    if currency != "USD" && currency != "CNY" {
        return None;
    }
    // `Number.isFinite` is false for anything but a number.
    let price = |key: &str| r.get(key).and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0 && *n < 1e9);
    let (input, output) = (price("inputPerMillion")?, price("outputPerMillion")?);
    Some(json!({"asOf": as_of, "currency": currency, "inputPerMillion": js_number(input), "outputPerMillion": js_number(output)}))
}

/// `/^\d{4}-\d\d-\d\d$/`, a real calendar date, and not after `now` (midnight UTC of that day).
fn valid_day(text: &str, now_ms: i64) -> bool {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10 && bytes.iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() });
    if !shape {
        return false;
    }
    let Ok(day) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") else { return false };
    let Some(midnight) = day.and_hms_opt(0, 0, 0) else { return false };
    midnight.and_utc().timestamp_millis() <= now_ms
}

/// What a call reported about its usage (`Counts` of accounting.ts).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    /// `api`, `mixed` or `estimated`, when the provider layer classified the figures.
    pub measurement: Option<String>,
}

/// A whole, non-negative token count (`Number.isSafeInteger(n) && n >= 0`).
fn count(n: Option<i64>) -> Option<i64> {
    n.filter(|n| *n >= 0 && *n <= 9_007_199_254_740_991)
}

/// `measure`: writes the reported figures into a call entry (`CallEntry`) and its source.
pub fn measure(row: &mut Value, counts: &Counts, source: &str) {
    let Some(row) = row.as_object_mut() else { return };
    if let Some(n) = count(counts.prompt_tokens) {
        row.insert("input".into(), json!(n));
    }
    if let Some(n) = count(counts.completion_tokens) {
        row.insert("output".into(), json!(n));
    }
    row.insert("source".into(), json!(counts.measurement.as_deref().unwrap_or(source)));
}

/// `classifyUsage`: `api` when the provider reported both figures, `mixed` for one, else
/// `estimated`.
pub fn classify(prompt: Option<i64>, completion: Option<i64>) -> &'static str {
    let reported = [prompt, completion].into_iter().filter(|n| count(*n).is_some_and(|n| n > 0)).count();
    match reported {
        2 => "api",
        1 => "mixed",
        _ => "estimated",
    }
}

/// Sets `rate` on a call entry, or leaves it out when there is none.
pub fn set_rate(row: &mut Value, rate: Option<Value>) {
    if let (Some(row), Some(rate)) = (row.as_object_mut(), rate) {
        row.insert("rate".into(), rate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_780_000_000_000; // 2026-05-28

    fn table(rate: Value) -> String {
        json!({"prov_a": {"m1": rate}}).to_string()
    }

    #[test]
    fn a_complete_rate_is_taken_as_given() {
        let t = table(json!({"asOf": "2026-01-31", "currency": "USD", "inputPerMillion": 2.5, "outputPerMillion": 10, "extra": 1}));
        assert_eq!(
            rate_from(&t, "prov_a", "m1", NOW),
            Some(json!({"asOf": "2026-01-31", "currency": "USD", "inputPerMillion": 2.5, "outputPerMillion": 10}))
        );
        let cny = table(json!({"asOf": "2026-05-28", "currency": "CNY", "inputPerMillion": 0, "outputPerMillion": 0.5}));
        assert_eq!(rate_from(&cny, "prov_a", "m1", NOW).unwrap()["currency"], "CNY", "today counts");
        assert_eq!(rate_from(&t, "prov_a", "other", NOW), None);
        assert_eq!(rate_from(&t, "prov_b", "m1", NOW), None);
        assert_eq!(rate_from(&t, "", "m1", NOW), None);
    }

    #[test]
    fn implausible_rates_are_refused() {
        for bad in [
            json!({"asOf": "2026-06-01", "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": "2026-02-30", "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": "2026-1-01", "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": " 2026-01-01", "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": 20260101, "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": "2026-01-01", "currency": "EUR", "inputPerMillion": 1, "outputPerMillion": 1}),
            json!({"asOf": "2026-01-01", "currency": "USD", "inputPerMillion": -1, "outputPerMillion": 1}),
            json!({"asOf": "2026-01-01", "currency": "USD", "inputPerMillion": 1, "outputPerMillion": 1e9}),
            json!({"asOf": "2026-01-01", "currency": "USD", "inputPerMillion": "1", "outputPerMillion": 1}),
            json!({"asOf": "2026-01-01", "currency": "USD", "inputPerMillion": 1}),
            json!("2026-01-01"),
        ] {
            assert_eq!(rate_from(&table(bad.clone()), "prov_a", "m1", NOW), None, "{bad}");
        }
        assert_eq!(rate_from("not json", "prov_a", "m1", NOW), None);
        assert_eq!(rate_from("[]", "prov_a", "m1", NOW), None);
    }

    #[test]
    fn measure_and_classify_follow_the_typescript_rules() {
        let mut row = json!({"id": "a", "source": "unknown", "input": 9});
        measure(&mut row, &Counts { prompt_tokens: Some(12), completion_tokens: None, measurement: None }, "mixed");
        assert_eq!(row, json!({"id": "a", "source": "mixed", "input": 12}));
        measure(&mut row, &Counts { prompt_tokens: Some(-1), completion_tokens: Some(3), measurement: Some("api".into()) }, "cli");
        assert_eq!(row, json!({"id": "a", "source": "api", "input": 12, "output": 3}));
        assert_eq!(classify(Some(5), Some(7)), "api");
        assert_eq!(classify(Some(5), Some(0)), "mixed");
        assert_eq!(classify(None, Some(1)), "mixed");
        assert_eq!(classify(None, None), "estimated");
        assert_eq!(classify(Some(-3), Some(0)), "estimated");
        let mut priced = json!({"id": "b"});
        set_rate(&mut priced, None);
        assert_eq!(priced, json!({"id": "b"}));
        set_rate(&mut priced, Some(json!({"currency": "USD"})));
        assert_eq!(priced["rate"]["currency"], "USD");
    }
}
