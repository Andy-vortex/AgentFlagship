//! When Claude's account has nothing left (O5-A3): recognised from the events the CLI writes about its own
//! requests, never from what somebody said. Nothing here asks for a quota, reads a login or tries again.
//!
//! The fields are the documented ones (read 2026-12-26):
//! - `result`: `is_error` is true when a failed request ended the run, also with `subtype` "success";
//!   `api_error_status` is that request's HTTP status, and `result` then holds the CLI's message
//!   (<https://code.claude.com/docs/en/headless>, <https://code.claude.com/docs/en/agent-sdk/typescript>);
//! - `system`/`api_retry`: `error` names why a request is sent again, `usage_limit.resets_at` when the limit
//!   ends, in Unix seconds. A limit that ends the run at once comes without this event;
//! - `assistant`: `error` in the same words, on the message that reports the failed request.
//!
//! `is_error` decides: a run that got over its limit has not stopped at it.

use chrono::{Local, TimeZone};
use serde_json::Value;

use super::text::{js_head, js_len, js_trim};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The allowance is used up, or too many requests came at once: the API answers both with 429.
    Limit,
    /// Credit or payment.
    Billing,
}

impl Kind {
    fn after(self) -> &'static str {
        match self {
            Kind::Limit => "等恢复后",
            Kind::Billing => "处理好余额或付款后",
        }
    }
}

fn kind_of(error: &Value) -> Option<Kind> {
    match error.as_str()? {
        "rate_limit" => Some(Kind::Limit),
        "billing_error" => Some(Kind::Billing),
        _ => None,
    }
}

/// A request the CLI sends again by itself.
pub fn is_retry(event: &Value) -> bool {
    event["type"] == "system" && event["subtype"] == "api_retry"
}

/// Why a run ended without its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaStop {
    kind: Kind,
    /// When the limit ends (Unix seconds), if the CLI said so.
    resets_at: Option<i64>,
    /// The CLI's message.
    pub said: Option<String>,
}

const SAID_CHARS: usize = 200;

impl QuotaStop {
    /// Of a run that delivered nothing: whose limit, until when if that is known, and what the user can do.
    /// Ends a sentence.
    pub fn words(&self) -> String {
        let after = self.kind.after();
        format!("{}软件不会为此自动重试，也不会自动换账号；可以{after}再重试，或交给别的成员。", self.facts())
    }

    /// Of a delivery that may be half of it, for whoever decides whether it is used. Ends a sentence.
    pub fn unfinished(&self) -> String {
        let after = self.kind.after();
        format!("成员没有正常做完就停了，交付可能不完整：{}可以先看过改动再决定要不要用，或{after}接着做。", self.facts())
    }

    /// What `unfinished` said, for somebody who cannot have it gone on with any more.
    pub fn without_going_on(told: &str) -> String {
        [Kind::Limit, Kind::Billing]
            .into_iter()
            .fold(told.to_string(), |told, kind| told.replace(&format!("，或{}接着做", kind.after()), ""))
    }

    fn facts(&self) -> String {
        let what = match self.kind {
            Kind::Limit => "Claude 的用量到了上限（额度用完，或短时间内请求太多）",
            Kind::Billing => "Claude 账号的余额或付款有问题，请求被拒绝",
        };
        let mut out = format!("{what}。用的是本机 Claude CLI 现在的账号或服务商。");
        let reset = self.resets_at.and_then(|at| Local.timestamp_opt(at, 0).single());
        if let Some(at) = reset {
            out.push_str(&format!("Claude CLI 给出的恢复时间：{}（本机时间）。", at.format("%Y-%m-%d %H:%M")));
        }
        match self.said.as_deref().map(one_line).filter(|s| !s.is_empty()) {
            Some(said) => out.push_str(&format!("Claude CLI 的原话：“{said}”。")),
            None if reset.is_none() => out.push_str("Claude CLI 没有说什么时候恢复。"),
            None => {}
        }
        out
    }
}

fn one_line(text: &str) -> String {
    let text = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if js_len(&text) > SAID_CHARS { format!("{}…", js_head(&text, SAID_CHARS)) } else { text }
}

/// Follows a run's events.
#[derive(Default)]
pub struct QuotaWatch {
    /// What the last failed request failed with, until one succeeds.
    trouble: Option<Kind>,
    resets_at: Option<i64>,
    stop: Option<QuotaStop>,
}

impl QuotaWatch {
    pub fn stop(&self) -> Option<&QuotaStop> {
        self.stop.as_ref()
    }

    pub fn event(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("system") if is_retry(event) => {
                self.trouble = kind_of(&event["error"]);
                self.resets_at = event["usage_limit"]["resets_at"].as_i64();
            }
            // A subagent's own trouble is not the run's.
            Some("assistant") if event["parent_tool_use_id"].is_null() => {
                let failed = kind_of(&event["error"]);
                if failed.is_none() || failed != self.trouble {
                    self.resets_at = None;
                }
                self.trouble = failed;
            }
            Some("result") => self.stop = self.ended(event),
            _ => {}
        }
    }

    fn ended(&self, result: &Value) -> Option<QuotaStop> {
        if result["is_error"] != true {
            return None;
        }
        let kind = match (result["api_error_status"].as_i64(), self.trouble) {
            (_, Some(Kind::Billing)) | (Some(402), _) => Kind::Billing,
            (Some(429), _) | (None, Some(Kind::Limit)) => Kind::Limit,
            _ => return None,
        };
        let said = result["result"].as_str().map(js_trim).filter(|t| !t.is_empty()).map(str::to_string);
        Some(QuotaStop { kind, resets_at: self.resets_at, said })
    }
}

#[cfg(test)]
#[path = "claude_quota_flow_tests.rs"]
mod flow_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn watch(events: &[Value]) -> Option<QuotaStop> {
        let mut watch = QuotaWatch::default();
        events.iter().for_each(|e| watch.event(e));
        watch.stop
    }

    fn retry(error: &str) -> Value {
        json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":500,"error_status":429,"error":error})
    }

    fn failed(status: Value, said: &str) -> Value {
        json!({"type":"result","subtype":"success","is_error":true,"api_error_status":status,"result":said})
    }

    fn kind(events: &[Value]) -> Option<Kind> {
        watch(events).map(|s| s.kind)
    }

    #[test]
    fn each_documented_signal_is_enough_once_the_run_has_failed() {
        let limit = "You've hit your session limit · resets 3:45pm";
        let message = |error: &str| json!({"type":"assistant","error":error,"parent_tool_use_id":null,"message":{"content":[]}});
        assert_eq!(kind(&[failed(json!(429), limit)]), Some(Kind::Limit));
        assert_eq!(kind(&[message("rate_limit"), failed(Value::Null, limit)]), Some(Kind::Limit));
        assert_eq!(kind(&[retry("rate_limit"), failed(Value::Null, limit)]), Some(Kind::Limit));
        assert_eq!(kind(&[message("billing_error"), failed(json!(400), "Credit balance is too low")]), Some(Kind::Billing));
        assert_eq!(kind(&[retry("billing_error"), failed(Value::Null, "")]), Some(Kind::Billing));
        assert_eq!(kind(&[failed(json!(402), "")]), Some(Kind::Billing), "the status alone");
    }

    #[test]
    fn other_failures_and_a_run_that_got_over_it_are_not_a_used_up_quota() {
        let fine = json!({"type":"result","subtype":"success","is_error":false,"result":"rate_limit 429 usage limit reached"});
        let answer = json!({"type":"assistant","message":{"content":[{"type":"text","text":"rate limit"}]}});
        assert_eq!(kind(&[retry("rate_limit"), fine.clone()]), None);
        assert_eq!(kind(&[retry("rate_limit"), answer.clone(), failed(Value::Null, "API Error")]), None, "it went on after the retry");
        assert_eq!(kind(&[retry("rate_limit"), failed(json!(401), "Invalid API key")]), None);
        for error in ["authentication_failed", "overloaded", "server_error", "unknown"] {
            assert_eq!(kind(&[retry(error), failed(Value::Null, "rate limit")]), None, "{error}");
        }
        let agent = json!({"type":"assistant","error":"rate_limit","parent_tool_use_id":"t1","message":{"content":[]}});
        assert_eq!(kind(&[agent, failed(Value::Null, "x")]), None, "a subagent's");
        // Not documented when this was designed, and not needed.
        let event = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected"}});
        assert_eq!(kind(&[event, failed(Value::Null, "x")]), None);
        // The words alone are nothing.
        assert_eq!(kind(&[answer, failed(Value::Null, "You've hit your session limit")]), None);
        assert_eq!(kind(&[retry("rate_limit")]), None, "still running");
        assert_eq!(kind(&[failed(json!(429), "x"), fine]), None, "a later result is the run's");
    }

    #[test]
    fn the_reset_time_of_one_failure_is_not_told_of_another() {
        let mut limited = retry("rate_limit");
        limited["usage_limit"] = json!({"resets_at": 1_798_000_000});
        let billing = json!({"type":"assistant","error":"billing_error","parent_tool_use_id":null,"message":{"content":[]}});
        let resets = |events: &[Value]| watch(events).unwrap().resets_at;
        assert_eq!(resets(&[limited.clone(), failed(json!(429), "")]), Some(1_798_000_000));
        assert_eq!(resets(&[limited.clone(), billing, failed(Value::Null, "")]), None);
        assert_eq!(resets(&[limited, retry("rate_limit"), failed(json!(429), "")]), None, "the last retry did not say");
    }

    #[test]
    fn the_words_name_whose_limit_until_when_and_what_to_do() {
        let mut waiting = retry("rate_limit");
        waiting["usage_limit"] = json!({"resets_at": 1_798_000_000, "rate_limit_type": "seven_day"});
        let at = Local.timestamp_opt(1_798_000_000, 0).unwrap().format("%Y-%m-%d %H:%M").to_string();
        let words = watch(&[waiting, failed(json!(429), "")]).unwrap().words();
        assert!(words.contains(&at), "{words}");
        assert!(!words.contains("没有说什么时候"), "{words}");

        let words = watch(&[failed(json!(429), "You've hit your limit\r\n\u{1b}· resets 3pm")]).unwrap().words();
        assert_eq!(
            words,
            "Claude 的用量到了上限（额度用完，或短时间内请求太多）。用的是本机 Claude CLI 现在的账号或服务商。Claude CLI 的原话：“You've hit your limit · resets 3pm”。软件不会为此自动重试，也不会自动换账号；可以等恢复后再重试，或交给别的成员。"
        );

        let words = watch(&[failed(json!(429), "")]).unwrap().words();
        assert!(words.contains("Claude CLI 没有说什么时候恢复。"), "{words}");
        let words = watch(&[retry("billing_error"), failed(Value::Null, &"长".repeat(500))]).unwrap().words();
        assert!(words.contains("余额或付款") && words.contains("处理好余额或付款后再重试") && js_len(&words) < 400, "{words}");
    }
}
