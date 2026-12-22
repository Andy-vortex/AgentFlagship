// 改编自 Orca（https://github.com/stablyai/orca）提交 3381ac9 的 src/shared/automations/scheduling/automation-schedule-spread.ts、automation-schedule-calendar.ts、automation-schedule-occurrences.ts
// Copyright (c) 2026 Lovecast Inc. MIT 许可，全文见 THIRD-PARTY-NOTICES.md 第 7 节
// 本项目的改动：错峰与墙上时间换算逐行转写成 Rust；按天找槽位和夏令时规则按 Orca 的规则在 Rust 里重写，只支持四种时间表、时区由调用方注入

//! When a schedule falls due. Pure functions: every instant comes in as a parameter (Unix epoch
//! milliseconds) and the wall clock comes from a `Zone`, so nothing here reads the system clock
//! and tests inject zones with known daylight-saving rules.
//!
//! Daylight saving follows Orca (RFC 5545): a wall time the spring change skips fires the gap's
//! length later (02:30 fires at 03:30 on a one-hour gap; 02:15 fires at 02:45 on Lord Howe's
//! 30-minute gap), and a wall time the autumn change repeats fires once, on its first pass.
//! `every_hours` is a fixed list of wall times, so its repeated hour also fires once (Orca's
//! HOURLY fires twice; ours does not, on purpose).

use super::spec::{ClockTime, Spec};

pub const MINUTE_MS: i64 = 60 * 1000;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

/// Hourly and daily schedules land on :00 on every desktop at once; each starts up to this much
/// later (Orca `MAX_SCHEDULE_SPREAD_MS`).
pub const MAX_SPREAD_MS: i64 = 3 * 60 * 1000;
/// Schedules closer together than this keep their exact minute (Orca `MIN_SPREAD_GAP_MS`).
pub const MIN_SPREAD_GAP_MS: i64 = 15 * 60 * 1000;

/// How many wall days `next_after` / `latest_at_or_before` look through, the anchor's own day
/// included: a weekly schedule with one day is at most 7 wall days away.
const SCAN_DAYS: i64 = 8;

/// The wall clock a schedule is read on.
pub trait Zone {
    /// Wall clock minus UTC, in milliseconds, in effect at the instant `utc_ms`.
    fn offset_ms(&self, utc_ms: i64) -> i64;
}

/// The host's own clock (`chrono::Local`), the only zone the kernel uses (ruling: no IANA zones in v1).
pub struct HostZone;

impl Zone for HostZone {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        use chrono::{Offset, TimeZone};
        match chrono::DateTime::from_timestamp_millis(utc_ms) {
            Some(at) => i64::from(chrono::Local.offset_from_utc_datetime(&at.naive_utc()).fix().local_minus_utc()) * 1000,
            None => 0,
        }
    }
}

/// The instant a wall time (milliseconds since 1970-01-01 00:00 on the wall clock) resolves to,
/// as local date maths resolves it: a skipped time moves forward, a repeated one takes the first.
/// Orca automation-schedule-calendar.ts:89-101 (`instantOf`), line for line.
pub fn instant_of(zone: &dyn Zone, wall: i64) -> i64 {
    let before = zone.offset_ms(wall - DAY_MS);
    let after = zone.offset_ms(wall + DAY_MS);
    let early = wall - before;
    let late = wall - after;
    let early_fits = zone.offset_ms(early) == before;
    let late_fits = zone.offset_ms(late) == after;
    if early_fits && late_fits {
        return early.min(late);
    }
    if late_fits && !early_fits { late } else { early }
}

/// The wall day (days since 1970-01-01 on the wall clock) the instant `at` falls on.
pub fn wall_day(zone: &dyn Zone, at: i64) -> i64 {
    (at + zone.offset_ms(at)).div_euclid(DAY_MS)
}

/// ISO weekday of a wall day: 1 = Monday … 7 = Sunday (1970-01-01 was a Thursday).
pub fn iso_weekday(day: i64) -> u8 {
    ((day + 3).rem_euclid(7) + 1) as u8
}

/// The wall times (as in `instant_of`) a schedule names on wall day `day`, ascending.
fn walls_on(spec: &Spec, day: i64) -> Vec<i64> {
    let at = |time: ClockTime| day * DAY_MS + i64::from(time.hour) * HOUR_MS + i64::from(time.minute) * MINUTE_MS;
    match spec {
        Spec::Daily { time } => vec![at(*time)],
        Spec::Weekdays { time } if iso_weekday(day) <= 5 => vec![at(*time)],
        Spec::Weekdays { .. } => Vec::new(),
        Spec::Weekly { days, time } if days.contains(&iso_weekday(day)) => vec![at(*time)],
        Spec::Weekly { .. } => Vec::new(),
        Spec::EveryHours { n, minute } => (0..24u8).step_by(usize::from(*n)).map(|hour| at(ClockTime { hour, minute: *minute })).collect(),
    }
}

/// The first time the schedule names strictly after `after`. `None` only if the zone jumps by more
/// than a day (no real zone does). Orca automation-schedule-occurrences.ts:32-55
/// (`scanDayCandidates`), rewritten on wall days: from `after`'s own wall day on, the first day
/// with any time past `after` gives the nearest of its times. As in Orca, a skipped time of the
/// day before that moves past midnight into this day is not looked for (no zone in use changes
/// its clock late enough in the evening for that).
pub fn next_after(spec: &Spec, zone: &dyn Zone, after: i64) -> Option<i64> {
    let first = wall_day(zone, after);
    (first..first + SCAN_DAYS)
        .find_map(|day| walls_on(spec, day).into_iter().map(|wall| instant_of(zone, wall)).filter(|at| *at > after).min())
}

/// The last time the schedule names at or before `at` (the slot a run that is due now belongs
/// to): the same scan backwards, from `at`'s own wall day.
pub fn latest_at_or_before(spec: &Spec, zone: &dyn Zone, at: i64) -> Option<i64> {
    let last = wall_day(zone, at);
    (last - SCAN_DAYS + 1..=last)
        .rev()
        .find_map(|day| walls_on(spec, day).into_iter().map(|wall| instant_of(zone, wall)).filter(|slot| *slot <= at).max())
}

/// Every slot in `(after, until]`, oldest first, at most `limit` of them (what a run missed while
/// the kernel was off).
pub fn slots_between(spec: &Spec, zone: &dyn Zone, after: i64, until: i64, limit: usize) -> Vec<i64> {
    let mut out = Vec::new();
    let mut cursor = after;
    while out.len() < limit {
        match next_after(spec, zone, cursor) {
            Some(slot) if slot <= until => {
                out.push(slot);
                cursor = slot;
            }
            _ => break,
        }
    }
    out
}

/// How long after the slot `occurrence` this schedule's run starts, fixed by its id. Orca
/// automation-schedule-spread.ts:17-33 (`automationScheduleSpreadMs`), line for line.
pub fn spread_ms(id: &str, spec: &Spec, zone: &dyn Zone, occurrence: i64) -> i64 {
    match next_after(spec, zone, occurrence) {
        Some(next) => spread_for_gap(id, next - occurrence),
        None => 0,
    }
}

/// The spread for a schedule whose next slot is `gap_ms` after this one: none under 15 minutes.
pub fn spread_for_gap(id: &str, gap_ms: i64) -> i64 {
    if gap_ms >= MIN_SPREAD_GAP_MS { id_spread_ms(id) } else { 0 }
}

/// `floor(idFraction(id) * MAX_SPREAD_MS)` in whole numbers: the hash times 180,000 fits in 50
/// bits, so this equals the floating-point product exactly.
pub fn id_spread_ms(id: &str) -> i64 {
    ((u64::from(id_hash(id)) * MAX_SPREAD_MS as u64) >> 32) as i64
}

/// FNV-1a of the id's UTF-16 code units (JavaScript `charCodeAt`) with a murmur3 finalizer.
/// Orca automation-schedule-spread.ts:40-53 (`idFraction`), line for line, before the division.
fn id_hash(id: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in id.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^= hash >> 16;
    hash
}
