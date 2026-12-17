//! Failure handling for model provider calls (audit item P1-14): how an answer ended, which
//! failures are retried, how long to wait, and the time limits of one call. Pure policy with no
//! I/O; the provider router of the next stage uses it for every request.
//!
//! Rules: `401`/`403` and other client errors are never retried; `408`, `429` and `5xx` and
//! connection failures are retried a bounded number of times with exponential backoff and jitter;
//! a `Retry-After` header is honoured when it is within the cap (a longer one ends the retries);
//! no wait may run past the call's total time limit. Log lines about retries carry no secrets.

use std::time::{Duration, SystemTime};

use chrono::DateTime;

/// How a model's answer ended, from its finish reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Complete,
    /// Cut off at the output limit: the answer is incomplete and must not be used as whole.
    Truncated,
    /// Withheld by the provider's content filter.
    Filtered,
    /// Stopped to call a tool.
    ToolCall,
    Unknown,
}

/// `finish_reason` (OpenAI-style) or `stop_reason` (Anthropic-style) of an answer.
pub fn finish(reason: Option<&str>) -> Finish {
    match reason.map(str::to_ascii_lowercase).as_deref() {
        Some("stop" | "end_turn" | "stop_sequence") => Finish::Complete,
        Some("length" | "max_tokens" | "model_length") => Finish::Truncated,
        Some("content_filter" | "refusal" | "safety") => Finish::Filtered,
        Some("tool_calls" | "tool_use" | "function_call") => Finish::ToolCall,
        _ => Finish::Unknown,
    }
}

/// What went wrong with one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The connection could not be made, or broke before an answer.
    Connect,
    /// The attempt ran past its time limit.
    Timeout,
    /// The provider answered with this HTTP status.
    Status(u16),
}

/// Why no further attempt is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUp {
    /// `401` or `403`: the key is wrong or lacks access; retrying cannot help.
    Auth,
    /// Another client error (`400`, `404`, `422`…): the request itself is wrong.
    Request,
    /// The bounded number of attempts is used up.
    Attempts,
    /// The provider asked to wait longer than the cap allows.
    RetryAfterTooLong,
    /// The wait would run past the call's total time limit.
    Deadline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Retry(Duration),
    Stop(GiveUp),
}

/// Retry limits of one call.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Attempts in all, the first one included.
    pub max_attempts: u32,
    pub base_delay: Duration,
    /// No single wait is longer.
    pub max_delay: Duration,
    /// Time to connect, per attempt.
    pub connect_timeout: Duration,
    /// Time for the whole call, every attempt and wait included.
    pub total_timeout: Duration,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            max_attempts: 4,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(180),
        }
    }
}

/// Whether a failure may be retried at all.
pub fn retryable(failure: Failure) -> Result<(), GiveUp> {
    match failure {
        Failure::Connect | Failure::Timeout => Ok(()),
        Failure::Status(401 | 403) => Err(GiveUp::Auth),
        Failure::Status(408 | 409 | 425 | 429) => Ok(()),
        Failure::Status(s) if (500..=599).contains(&s) => Ok(()),
        Failure::Status(_) => Err(GiveUp::Request),
    }
}

/// A `Retry-After` value: whole seconds or an HTTP date.
pub fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = DateTime::parse_from_rfc2822(value).ok()?;
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(at.timestamp()).ok()?);
    Some(at.duration_since(now).unwrap_or(Duration::ZERO))
}

impl Policy {
    /// The exponential wait before attempt `attempt + 1` (`attempt` counts from 1), with "equal
    /// jitter": half the step is fixed, half is `jitter` (a random number in `0..1`).
    pub fn backoff(&self, attempt: u32, jitter: f64) -> Duration {
        let step = self.base_delay.saturating_mul(1u32.checked_shl(attempt.saturating_sub(1)).unwrap_or(u32::MAX)).min(self.max_delay);
        let jitter = jitter.clamp(0.0, 1.0);
        step / 2 + step.mul_f64(jitter / 2.0)
    }

    /// After attempt `attempt` (counted from 1) failed with `failure`, `elapsed` into the call:
    /// retry after a wait, or stop and say why.
    pub fn decide(&self, attempt: u32, failure: Failure, retry_after: Option<Duration>, elapsed: Duration, jitter: f64) -> Decision {
        if let Err(reason) = retryable(failure) {
            return Decision::Stop(reason);
        }
        if attempt >= self.max_attempts {
            return Decision::Stop(GiveUp::Attempts);
        }
        let wait = match retry_after {
            Some(asked) if asked > self.max_delay => return Decision::Stop(GiveUp::RetryAfterTooLong),
            Some(asked) => asked.max(self.backoff(attempt, 0.0)),
            None => self.backoff(attempt, jitter),
        };
        if elapsed.saturating_add(wait) >= self.total_timeout {
            return Decision::Stop(GiveUp::Deadline);
        }
        Decision::Retry(wait)
    }

    /// The time limit of the next attempt: what is left of the total.
    pub fn attempt_timeout(&self, elapsed: Duration) -> Duration {
        self.total_timeout.saturating_sub(elapsed)
    }
}

/// The log fields of a retry, with the provider key and anything sealed redacted.
pub fn log_retry(provider: &str, attempt: u32, failure: Failure, decision: Decision, secrets: &[String]) -> serde_json::Value {
    let failure = match failure {
        Failure::Connect => "connect".to_string(),
        Failure::Timeout => "timeout".to_string(),
        Failure::Status(s) => format!("http {s}"),
    };
    let decision = match decision {
        Decision::Retry(wait) => format!("retry in {} ms", wait.as_millis()),
        Decision::Stop(reason) => format!("stop: {reason:?}"),
    };
    serde_json::json!({
        "provider": crate::logging::redact(provider, secrets),
        "attempt": attempt,
        "failure": failure,
        "decision": decision,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn finish_reasons_mark_truncated_answers() {
        assert_eq!(finish(Some("stop")), Finish::Complete);
        assert_eq!(finish(Some("end_turn")), Finish::Complete);
        assert_eq!(finish(Some("length")), Finish::Truncated);
        assert_eq!(finish(Some("MAX_TOKENS")), Finish::Truncated);
        assert_eq!(finish(Some("content_filter")), Finish::Filtered);
        assert_eq!(finish(Some("tool_use")), Finish::ToolCall);
        assert_eq!(finish(None), Finish::Unknown);
    }

    #[test]
    fn auth_and_request_errors_are_never_retried() {
        let p = Policy::default();
        assert_eq!(p.decide(1, Failure::Status(401), None, S(0), 0.5), Decision::Stop(GiveUp::Auth));
        assert_eq!(p.decide(1, Failure::Status(403), Some(S(1)), S(0), 0.5), Decision::Stop(GiveUp::Auth));
        assert_eq!(p.decide(1, Failure::Status(400), None, S(0), 0.5), Decision::Stop(GiveUp::Request));
        assert_eq!(p.decide(1, Failure::Status(404), None, S(0), 0.5), Decision::Stop(GiveUp::Request));
    }

    #[test]
    fn rate_limits_server_errors_and_connection_failures_back_off_exponentially() {
        let p = Policy::default();
        assert_eq!(p.decide(1, Failure::Status(429), None, S(0), 0.0), Decision::Retry(MS(250)));
        assert_eq!(p.decide(2, Failure::Status(503), None, S(0), 0.0), Decision::Retry(MS(500)));
        assert_eq!(p.decide(3, Failure::Connect, None, S(0), 1.0), Decision::Retry(MS(2000)));
        assert_eq!(p.decide(4, Failure::Timeout, None, S(0), 0.0), Decision::Stop(GiveUp::Attempts));
        // Every wait stays within [step/2, step] and the cap.
        let wide = Policy { max_attempts: 50, ..p };
        for attempt in 1..40 {
            let d = wide.backoff(attempt, 0.999);
            assert!(d <= wide.max_delay, "{attempt}: {d:?}");
        }
    }

    #[test]
    fn retry_after_is_honoured_within_the_cap() {
        let p = Policy::default();
        assert_eq!(p.decide(1, Failure::Status(429), Some(S(7)), S(0), 0.9), Decision::Retry(S(7)));
        // A shorter ask than the backoff floor waits the floor.
        assert_eq!(p.decide(3, Failure::Status(429), Some(S(0)), S(0), 0.9), Decision::Retry(MS(1000)));
        assert_eq!(p.decide(1, Failure::Status(429), Some(S(31)), S(0), 0.0), Decision::Stop(GiveUp::RetryAfterTooLong));
    }

    #[test]
    fn no_wait_runs_past_the_total_time_limit() {
        let p = Policy::default();
        assert_eq!(p.decide(1, Failure::Status(500), Some(S(10)), S(175), 0.0), Decision::Stop(GiveUp::Deadline));
        assert_eq!(p.attempt_timeout(S(170)), S(10));
        assert_eq!(p.attempt_timeout(S(200)), Duration::ZERO);
    }

    #[test]
    fn retry_after_reads_seconds_and_http_dates() {
        let now = SystemTime::UNIX_EPOCH + S(1_445_412_470);
        assert_eq!(retry_after("120", now), Some(S(120)));
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now), Some(S(10)));
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:00:00 GMT", now), Some(Duration::ZERO));
        assert_eq!(retry_after("soon", now), None);
    }

    #[test]
    fn retry_logs_carry_no_secrets() {
        let fields = log_retry("relay sk-test-123", 2, Failure::Status(429), Decision::Retry(MS(800)), &["sk-test-123".into()]);
        let text = fields.to_string();
        assert!(!text.contains("sk-test-123"), "{text}");
        assert!(text.contains("retry in 800 ms"));
    }
}
