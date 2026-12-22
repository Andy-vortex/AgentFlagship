//! The four schedule shapes a scheduled task can have (design ext-o4-scheduled-tasks.md 2.4) and
//! their checks. The stored form is the JSON text of `schedules.spec_json`; the same rules are in
//! `packages/shared/src/schedule.ts` (`scheduleSpecError`), and both sides run the shared vectors
//! in `packages/shared/test/schedule-spec-vectors.json`.
//!
//! Every time is read on the host's wall clock. Weekdays are ISO numbers: 1 = Monday … 7 = Sunday.

use serde_json::{Map, Value};

/// The hour steps `every_hours` accepts: the divisors of 24 from 1 to 12, so the same wall times
/// repeat every day (at least one hour apart, ruling Q5).
pub const EVERY_HOURS_STEPS: [u8; 7] = [1, 2, 3, 4, 6, 8, 12];

/// A wall-clock time of day, `HH:MM` in the stored form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTime {
    pub hour: u8,
    pub minute: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spec {
    /// Every day at `time`.
    Daily { time: ClockTime },
    /// Monday to Friday at `time`.
    Weekdays { time: ClockTime },
    /// On the listed ISO weekdays (strictly ascending, 1–7, at least one) at `time`.
    Weekly { days: Vec<u8>, time: ClockTime },
    /// Every `n` hours on the wall clock, at the hours divisible by `n` (0, n, 2n … < 24), at `minute`.
    EveryHours { n: u8, minute: u8 },
}

/// Why a spec was refused. The codes are shared with the TypeScript check (`SCHEDULE_SPEC_ERRORS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecError {
    /// Not a JSON object (or not JSON at all).
    NotObject,
    /// `kind` missing, not a string, or not one of the four kinds.
    UnknownKind,
    /// A key the kind does not have.
    UnknownField,
    /// A key the kind needs is missing.
    MissingField,
    /// `time` is not a string `HH:MM` with HH 00–23 and MM 00–59.
    BadTime,
    /// `days` is not a strictly ascending list of 1–7 integers with at least one entry.
    BadDays,
    /// `n` is not one of `EVERY_HOURS_STEPS`.
    BadEveryHours,
    /// `minute` is not an integer 0–59.
    BadMinute,
}

impl SpecError {
    pub fn code(self) -> &'static str {
        match self {
            SpecError::NotObject => "not_object",
            SpecError::UnknownKind => "unknown_kind",
            SpecError::UnknownField => "unknown_field",
            SpecError::MissingField => "missing_field",
            SpecError::BadTime => "bad_time",
            SpecError::BadDays => "bad_days",
            SpecError::BadEveryHours => "bad_every_hours",
            SpecError::BadMinute => "bad_minute",
        }
    }
}

impl Spec {
    /// Parses the stored JSON text.
    pub fn parse(text: &str) -> Result<Spec, SpecError> {
        let value: Value = serde_json::from_str(text).map_err(|_| SpecError::NotObject)?;
        Spec::from_value(&value)
    }

    /// Checks a JSON value. The order of the checks is fixed (it decides which code a value with
    /// several faults gets): object, kind, unknown keys, missing keys, then each field in the
    /// order of the canonical form (`days` before `time`, `n` before `minute`).
    pub fn from_value(value: &Value) -> Result<Spec, SpecError> {
        let Some(object) = value.as_object() else { return Err(SpecError::NotObject) };
        let fields: &[&str] = match object.get("kind").and_then(Value::as_str) {
            Some("daily") | Some("weekdays") => &["time"],
            Some("weekly") => &["days", "time"],
            Some("every_hours") => &["n", "minute"],
            _ => return Err(SpecError::UnknownKind),
        };
        if object.keys().any(|key| key != "kind" && !fields.contains(&key.as_str())) {
            return Err(SpecError::UnknownField);
        }
        if fields.iter().any(|field| !object.contains_key(*field)) {
            return Err(SpecError::MissingField);
        }
        match object.get("kind").and_then(Value::as_str) {
            Some("daily") => Ok(Spec::Daily { time: clock_time(object)? }),
            Some("weekdays") => Ok(Spec::Weekdays { time: clock_time(object)? }),
            Some("weekly") => {
                let days = weekdays(object)?;
                Ok(Spec::Weekly { days, time: clock_time(object)? })
            }
            _ => {
                let n = small_integer(&object["n"])
                    .and_then(|n| u8::try_from(n).ok())
                    .filter(|n| EVERY_HOURS_STEPS.contains(n))
                    .ok_or(SpecError::BadEveryHours)?;
                let minute =
                    small_integer(&object["minute"]).and_then(|m| u8::try_from(m).ok()).filter(|m| *m <= 59).ok_or(SpecError::BadMinute)?;
                Ok(Spec::EveryHours { n, minute })
            }
        }
    }

    /// The canonical stored form: keys in a fixed order, no spaces.
    pub fn to_json(&self) -> String {
        match self {
            Spec::Daily { time } => format!(r#"{{"kind":"daily","time":"{}"}}"#, text(*time)),
            Spec::Weekdays { time } => format!(r#"{{"kind":"weekdays","time":"{}"}}"#, text(*time)),
            Spec::Weekly { days, time } => {
                let days: Vec<String> = days.iter().map(u8::to_string).collect();
                format!(r#"{{"kind":"weekly","days":[{}],"time":"{}"}}"#, days.join(","), text(*time))
            }
            Spec::EveryHours { n, minute } => format!(r#"{{"kind":"every_hours","n":{n},"minute":{minute}}}"#),
        }
    }
}

fn text(time: ClockTime) -> String {
    format!("{:02}:{:02}", time.hour, time.minute)
}

fn clock_time(object: &Map<String, Value>) -> Result<ClockTime, SpecError> {
    let Some(text) = object.get("time").and_then(Value::as_str) else { return Err(SpecError::BadTime) };
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' || ![0, 1, 3, 4].iter().all(|i| bytes[*i].is_ascii_digit()) {
        return Err(SpecError::BadTime);
    }
    let hour = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
    let minute = (bytes[3] - b'0') * 10 + (bytes[4] - b'0');
    if hour > 23 || minute > 59 {
        return Err(SpecError::BadTime);
    }
    Ok(ClockTime { hour, minute })
}

fn weekdays(object: &Map<String, Value>) -> Result<Vec<u8>, SpecError> {
    let Some(list) = object.get("days").and_then(Value::as_array) else { return Err(SpecError::BadDays) };
    let mut days = Vec::with_capacity(list.len());
    for item in list {
        let day = small_integer(item).and_then(|d| u8::try_from(d).ok()).filter(|d| (1..=7).contains(d));
        match day {
            Some(day) if days.last().is_none_or(|last| *last < day) => days.push(day),
            _ => return Err(SpecError::BadDays),
        }
    }
    if days.is_empty() {
        return Err(SpecError::BadDays);
    }
    Ok(days)
}

/// A JSON number with an integer value. `2.0` counts as 2: JavaScript cannot tell them apart, and
/// the TypeScript check (`Number.isInteger`) must give the same answer.
fn small_integer(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    (f.fract() == 0.0 && f.abs() < 1e9).then_some(f as i64)
}
