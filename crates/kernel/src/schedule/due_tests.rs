// Tests for what falls due and for the wake gate (block O4d). Every instant is a literal.

use super::due::{Due, LATE_TOLERANCE_MS, Span, TICK_MS, WAKE_SETTLE_MS, WakeGate, due};
use super::model::Missed;
use super::occurrence::{DAY_MS, MINUTE_MS, Zone, id_spread_ms};
use super::spec::Spec;

pub struct Utc;

impl Zone for Utc {
    fn offset_ms(&self, _utc_ms: i64) -> i64 {
        0
    }
}

/// 2026-03-02 (a Monday) 09:00 UTC.
const NINE: i64 = 1_772_442_000_000;
const ID: &str = "sch_0000000000000001";

fn at(policy: (Missed, i64), next: i64, now: i64, held: i64) -> Option<Due> {
    due(ID, &Spec::parse(r#"{"kind":"daily","time":"09:00"}"#).unwrap(), &Utc, next, policy, now, held)
}

const SKIP: (Missed, i64) = (Missed::Skip, 720);

// O4d: a slot starts after its spread, and is on time up to the tolerance.
#[test]
fn a_slot_starts_after_its_spread_and_is_late_after_the_tolerance() {
    let start = NINE + id_spread_ms(ID);
    assert!(id_spread_ms(ID) > 0, "this id has a spread");
    let run = Some(Due::Run { slot: NINE, late: false, earlier: None });
    assert_eq!(at(SKIP, NINE, NINE - 1, 0), None);
    assert_eq!(at(SKIP, NINE, start - 1, 0), None);
    assert_eq!(at(SKIP, NINE, start, 0), run);
    assert_eq!(at(SKIP, NINE, start + LATE_TOLERANCE_MS, 0), run);
    let missed = Some(Due::Missed(Span { first: NINE, last: NINE, times: 1 }));
    assert_eq!(at(SKIP, NINE, start + LATE_TOLERANCE_MS + 1, 0), missed, "the grace minutes mean nothing while skipping");
    assert_eq!(at(SKIP, NINE, start + LATE_TOLERANCE_MS + 1, 1), run, "the wake gate's own wait is not lateness");
}

// O4d: with make-up on, only the latest slot runs, and only within the grace.
#[test]
fn only_the_latest_missed_slot_is_made_up_for_within_the_grace() {
    let policy = (Missed::LatestWithinGrace, 60);
    let start = NINE + id_spread_ms(ID);
    let last = start + 60 * MINUTE_MS + LATE_TOLERANCE_MS;
    let earlier = Some(Span { first: NINE - 2 * DAY_MS, last: NINE - DAY_MS, times: 2 });
    assert_eq!(at(policy, NINE - 2 * DAY_MS, last, 0), Some(Due::Run { slot: NINE, late: true, earlier }));
    assert_eq!(at(policy, NINE - 2 * DAY_MS, last + 1, 0), Some(Due::Missed(Span { first: NINE - 2 * DAY_MS, last: NINE, times: 3 })));
    assert_eq!(at(policy, NINE - 2 * DAY_MS, start, 0), Some(Due::Run { slot: NINE, late: false, earlier }));
    // The slot of today is still waiting for its spread: yesterday's is the latest.
    assert_eq!(
        at((Missed::LatestWithinGrace, 720), NINE - DAY_MS, start - 1, 0),
        Some(Due::Missed(Span { first: NINE - DAY_MS, last: NINE - DAY_MS, times: 1 }))
    );
}

// O4d: decades of missed slots are counted up to a limit and still end at the latest one.
#[test]
fn a_very_long_absence_ends_at_the_latest_slot() {
    let due = at(SKIP, NINE, NINE + 20_000 * DAY_MS + DAY_MS / 2, 0);
    assert_eq!(due, Some(Due::Missed(Span { first: NINE, last: NINE + 20_000 * DAY_MS, times: 10_000 })));
}

// O4d: a wake holds everything back until it lasted, and credits at most the wait and one tick.
#[test]
fn a_wake_holds_runs_back_until_it_lasted() {
    let mut gate = WakeGate::default();
    let mut now = NINE;
    assert_eq!(gate.admit(now), Some(0), "the first look after a start");
    now += 3 * TICK_MS;
    assert_eq!(gate.admit(now), Some(0), "a slow tick is no wake");
    now += 60 * MINUTE_MS;
    let woke = now;
    assert_eq!(gate.admit(now), None);
    while now + TICK_MS < woke + WAKE_SETTLE_MS {
        now += TICK_MS;
        assert_eq!(gate.admit(now), None, "{} ms after the wake", now - woke);
    }
    now = woke + WAKE_SETTLE_MS;
    assert_eq!(gate.admit(now), Some(WAKE_SETTLE_MS));
    now += TICK_MS;
    assert_eq!(gate.admit(now), Some(0), "the wait is credited once");

    // A second sleep during the wait starts it anew; the credit stays bounded.
    now += DAY_MS;
    assert_eq!(gate.admit(now), None);
    now += DAY_MS;
    assert_eq!(gate.admit(now), None);
    now += TICK_MS;
    assert_eq!(gate.admit(now), None);
    now += 3 * TICK_MS;
    assert_eq!(gate.admit(now), Some(WAKE_SETTLE_MS + TICK_MS));

    // The clock was set back.
    now -= 60 * MINUTE_MS;
    assert_eq!(gate.admit(now), None);
    now += WAKE_SETTLE_MS - 2 * TICK_MS;
    assert_eq!(gate.admit(now), None);
    now += 2 * TICK_MS;
    assert_eq!(gate.admit(now), Some(WAKE_SETTLE_MS));
}

// O4d: nothing here reads a clock.
#[test]
fn what_is_due_reads_no_clock() {
    let code: String = include_str!("due.rs").lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    for word in ["now_ms", "SystemTime", "Instant", "::now("] {
        assert!(!code.contains(word), "{word}");
    }
}
