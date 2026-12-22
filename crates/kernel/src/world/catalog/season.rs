//! The season of a catalog item (`CatalogAvailability`): two days of the year, local date.

use serde::{Deserialize, Serialize};

/// `CatalogAvailability`: a seasonal item can be bought from `from` to `to`, both days included,
/// by the local date; `from` after `to` runs over the new year.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Availability {
    pub from: String,
    pub to: String,
}

/// `MM-DD` of a day that exists in every year (so not 02-29), as (month, day).
pub fn month_day(text: &str) -> Option<(u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b'-' {
        return None;
    }
    if !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() || !bytes[3].is_ascii_digit() || !bytes[4].is_ascii_digit() {
        return None;
    }
    let month: u32 = text[0..2].parse().ok()?;
    let day: u32 = text[3..5].parse().ok()?;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28,
        _ => return None,
    };
    if (1..=max_day).contains(&day) { Some((month, day)) } else { None }
}

impl Availability {
    /// Whether the local date (month 1..=12, day 1..=31) falls in the season.
    pub fn contains(&self, month: u32, day: u32) -> bool {
        let (Some(from), Some(to)) = (month_day(&self.from), month_day(&self.to)) else {
            return false;
        };
        let d = (month, day);
        if from <= to { from <= d && d <= to } else { d >= from || d <= to }
    }
}
