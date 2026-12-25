//! The season of a catalog item (`CatalogAvailability`): two days of the year, local date. Nothing
//! here reads a clock: the purchase says which day it is (`local_day` of its own instant), tests
//! give the instant and the zone.

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::schedule::occurrence::{HostZone, Zone, wall_day};

/// `CatalogAvailability`: a seasonal item can be bought from `from` to `to`, both days included,
/// by the local date; `from` after `to` runs over the new year.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Availability {
    pub from: String,
    pub to: String,
}

/// A day of the year: (month 1..=12, day 1..=31).
pub type Day = (u32, u32);

/// The day of the year on the wall clock of `zone` at the instant `at` (Unix milliseconds).
pub fn local_day(zone: &dyn Zone, at: i64) -> Day {
    let date = i32::try_from(wall_day(zone, at))
        .ok()
        .and_then(|day| chrono::NaiveDate::default().checked_add_signed(chrono::Duration::days(i64::from(day))));
    date.map_or((1, 1), |d| (d.month(), d.day()))
}

/// For tests of the finished program: `MM-DD`, the day the shop takes for today. Only decides which
/// seasonal items are on sale; anything else in it is ignored.
const TEST_DAY_ENV: &str = "AGENTHUB_WORLD_TEST_DAY";

/// Today on this computer's own clock, at the instant `now`.
pub fn today(now: i64) -> Day {
    day_in(&HostZone, std::env::var(TEST_DAY_ENV).ok().as_deref(), now)
}

fn day_in(zone: &dyn Zone, chosen: Option<&str>, now: i64) -> Day {
    chosen_day(chosen).unwrap_or_else(|| local_day(zone, now))
}

fn chosen_day(text: Option<&str>) -> Option<Day> {
    text.and_then(|t| month_day(t.trim()))
}

/// `MM-DD` of a day that exists in every year (so not 02-29), as (month, day).
pub fn month_day(text: &str) -> Option<Day> {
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

    /// `12 月 1 日—1 月 10 日`, as the refusal says it.
    pub fn text(&self) -> String {
        let say = |text: &str| month_day(text).map_or_else(|| text.to_string(), |(month, day)| format!("{month} 月 {day} 日"));
        format!("{}—{}", say(&self.from), say(&self.to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::occurrence::{DAY_MS, HOUR_MS, MINUTE_MS};

    /// A fixed offset from UTC, in minutes.
    struct Fixed(i64);
    impl Zone for Fixed {
        fn offset_ms(&self, _: i64) -> i64 {
            self.0 * MINUTE_MS
        }
    }

    /// The clock moves by an hour at one instant.
    struct Changes {
        at: i64,
        before: i64,
        after: i64,
    }
    impl Zone for Changes {
        fn offset_ms(&self, utc_ms: i64) -> i64 {
            (if utc_ms < self.at { self.before } else { self.after }) * HOUR_MS
        }
    }

    /// Unix milliseconds of a UTC wall time.
    fn utc(year: i32, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        let date = chrono::NaiveDate::from_ymd_opt(year, month, day).unwrap();
        (date - chrono::NaiveDate::default()).num_days() * DAY_MS + hour * HOUR_MS + minute * MINUTE_MS
    }

    fn season(from: &str, to: &str) -> Availability {
        Availability { from: from.into(), to: to.into() }
    }

    #[test]
    fn a_season_holds_both_its_days_and_may_run_over_the_new_year() {
        let summer = season("06-01", "08-31");
        for (day, on) in [((5, 31), false), ((6, 1), true), ((7, 15), true), ((8, 31), true), ((9, 1), false), ((1, 1), false)] {
            assert_eq!(summer.contains(day.0, day.1), on, "{day:?}");
        }
        let winter = season("12-01", "02-15");
        for (day, on) in
            [((11, 30), false), ((12, 1), true), ((12, 31), true), ((1, 1), true), ((2, 15), true), ((2, 16), false), ((7, 1), false)]
        {
            assert_eq!(winter.contains(day.0, day.1), on, "{day:?}");
        }
        // A leap day inside a season is in it.
        assert!(season("01-15", "03-05").contains(2, 29));
        assert!(!season("13-01", "02-15").contains(1, 1), "a season that is not one never opens");
        assert_eq!(winter.text(), "12 月 1 日—2 月 15 日");
    }

    /// The day for tests decides about sales and nothing else, so it is read in this one file.
    #[test]
    fn the_day_for_tests_is_read_in_one_place() {
        let mut found = Vec::new();
        let mut folders = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    // Not written out here, or this test would count itself.
                    let uses = text.matches(TEST_DAY_ENV).count() + text.matches("var(TEST_DAY_ENV)").count();
                    if uses > 0 {
                        found.push((path.file_name().unwrap().to_string_lossy().into_owned(), uses));
                    }
                }
            }
        }
        // Its name once, and reading it once (this line and the search above name the constant only).
        assert_eq!(found, [("season.rs".to_string(), 3)]);
    }

    #[test]
    fn the_day_is_the_wall_clocks_not_utcs() {
        // 2026-11-30 16:00 UTC is midnight of 1 December in Shanghai and still November in London and New York.
        let at = utc(2026, 11, 30, 16, 0);
        assert_eq!(local_day(&Fixed(8 * 60), at - 1), (11, 30));
        assert_eq!(local_day(&Fixed(8 * 60), at), (12, 1));
        assert_eq!(local_day(&Fixed(0), at), (11, 30));
        assert_eq!(local_day(&Fixed(-5 * 60), at), (11, 30));
        // Half-hour zones and the ends of the date line.
        assert_eq!(local_day(&Fixed(5 * 60 + 30), utc(2026, 11, 30, 18, 29)), (11, 30));
        assert_eq!(local_day(&Fixed(5 * 60 + 30), utc(2026, 11, 30, 18, 30)), (12, 1));
        assert_eq!(local_day(&Fixed(14 * 60), utc(2026, 12, 31, 10, 0)), (1, 1));
        assert_eq!(local_day(&Fixed(-12 * 60), utc(2027, 1, 1, 11, 59)), (12, 31));
        assert_eq!(local_day(&Fixed(0), utc(2028, 2, 29, 12, 0)), (2, 29));
        assert_eq!(local_day(&Fixed(-60), 0), (12, 31), "before 1970 on the wall clock");
    }

    #[test]
    fn the_day_turns_at_midnight_of_the_clock_in_force_on_days_the_clock_changes() {
        // New York, 2026-11-01 06:00 UTC: 02:00 back to 01:00. The day has 25 hours: 23:30 is still that day.
        let autumn = Changes { at: utc(2026, 11, 1, 6, 0), before: -4, after: -5 };
        assert_eq!(local_day(&autumn, utc(2026, 11, 1, 3, 59)), (10, 31));
        assert_eq!(local_day(&autumn, utc(2026, 11, 1, 4, 0)), (11, 1));
        assert_eq!(local_day(&autumn, utc(2026, 11, 2, 4, 30)), (11, 1), "with the summer offset it would be the 2nd");
        assert_eq!(local_day(&autumn, utc(2026, 11, 2, 5, 0)), (11, 2));
        // Berlin, 2027-03-28 01:00 UTC: 02:00 on to 03:00. The day has 23 hours.
        let spring = Changes { at: utc(2027, 3, 28, 1, 0), before: 1, after: 2 };
        assert_eq!(local_day(&spring, utc(2027, 3, 27, 22, 59)), (3, 27));
        assert_eq!(local_day(&spring, utc(2027, 3, 27, 23, 0)), (3, 28));
        assert_eq!(local_day(&spring, utc(2027, 3, 28, 22, 0)), (3, 29), "with the winter offset it would be the 28th");
        // Clocks that change at midnight itself (00:00 becomes 01:00): the new day starts at once.
        let midnight = Changes { at: utc(2026, 9, 6, 4, 0), before: -4, after: -3 };
        assert_eq!(local_day(&midnight, utc(2026, 9, 6, 3, 59)), (9, 5));
        assert_eq!(local_day(&midnight, utc(2026, 9, 6, 4, 0)), (9, 6));
        // Back over midnight (00:00 becomes 23:00): the day before is there again for an hour, and so is its season.
        let back = Changes { at: utc(2026, 11, 1, 4, 0), before: -4, after: -5 };
        assert_eq!(local_day(&back, utc(2026, 11, 1, 3, 59)), (10, 31));
        assert_eq!(local_day(&back, utc(2026, 11, 1, 4, 0)), (10, 31));
        assert_eq!(local_day(&back, utc(2026, 11, 1, 5, 0)), (11, 1));
    }

    #[test]
    fn today_is_the_date_on_this_computers_clock_all_year_round() {
        use chrono::TimeZone;
        if std::env::var_os(TEST_DAY_ENV).is_some() {
            return;
        }
        // Every five hours and a bit for three years, a leap year among them, and both sides of every midnight: month
        // ends, new years and the days the clock changes, against the calendar of the clock library.
        let start = utc(2026, 12, 1, 0, 0);
        let days = (0..3 * 366 * DAY_MS / (5 * HOUR_MS + 7 * MINUTE_MS)).map(|i| start + i * (5 * HOUR_MS + 7 * MINUTE_MS));
        let midnights = (0..3 * 366).filter_map(|d| {
            let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap() + chrono::Duration::days(d);
            Some(chrono::Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest()?.timestamp_millis())
        });
        for at in days.chain(midnights.flat_map(|at| [at - 1, at])) {
            let shown = chrono::Local.timestamp_millis_opt(at).unwrap().date_naive();
            assert_eq!(today(at), (shown.month(), shown.day()), "at {at}");
        }
    }

    #[test]
    fn a_chosen_day_goes_before_the_clock_and_without_one_the_zone_decides() {
        // Midnight of the new year in Shanghai, still the last afternoon of the old one in London.
        let new_year = utc(2026, 12, 31, 16, 0);
        for (zone, text, day) in
            [(8 * 60, None, (1, 1)), (0, None, (12, 31)), (8 * 60, Some("07-15"), (7, 15)), (0, Some("nonsense"), (12, 31))]
        {
            assert_eq!(day_in(&Fixed(zone), text, new_year), day, "{zone} {text:?}");
        }
        assert_eq!(day_in(&Fixed(8 * 60), None, new_year - 1), (12, 31));
        assert_eq!(day_in(&Fixed(8 * 60), None, utc(2027, 2, 28, 16, 0)), (3, 1), "no leap day in 2027");
        assert_eq!(day_in(&Fixed(8 * 60), None, utc(2028, 2, 28, 16, 0)), (2, 29));
    }

    #[test]
    fn the_test_day_is_a_day_of_the_year_or_nothing() {
        assert_eq!(chosen_day(Some(" 12-24 ")), Some((12, 24)));
        for text in [None, Some(""), Some("2026-12-24"), Some("13-01"), Some("02-30"), Some("yes")] {
            assert_eq!(chosen_day(text), None, "{text:?}");
        }
    }
}
