// Tests for the schedule shapes and due times (block O4b). Every instant is a literal; nothing
// here reads the system clock. Zones are tables of real daylight-saving changes, read from the
// IANA data (ICU, via JavaScript `Intl`) for 2026-2028, so they do not depend on the host's zone.

use serde_json::Value;

use super::occurrence::{
    DAY_MS, HOUR_MS, HostZone, MAX_SPREAD_MS, MIN_SPREAD_GAP_MS, MINUTE_MS, Zone, id_spread_ms, instant_of, iso_weekday,
    latest_at_or_before, next_after, slots_between, spread_for_gap, spread_ms,
};
use super::spec::{ClockTime, EVERY_HOURS_STEPS, Spec, SpecError};

/// A zone given as its offset changes: `(first UTC millisecond, offset in minutes)`, ascending.
/// The first entry's offset also applies before it.
struct Table(&'static [(i64, i64)]);

impl Zone for Table {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        let mut offset = self.0[0].1;
        for (from, minutes) in self.0 {
            if utc_ms >= *from {
                offset = *minutes;
            }
        }
        offset * MINUTE_MS
    }
}

/// A zone without daylight saving.
struct Fixed(i64);

impl Zone for Fixed {
    fn offset_ms(&self, _utc_ms: i64) -> i64 {
        self.0 * MINUTE_MS
    }
}

const UTC: Fixed = Fixed(0);
/// Asia/Kathmandu, UTC+05:45 all year.
const KATHMANDU: Fixed = Fixed(345);
/// America/New_York 2026-2028: EST -05:00, EDT -04:00, changes at 02:00 local.
const NEW_YORK: Table = Table(&[
    (1_767_225_600_000, -300),
    (1_772_953_200_000, -240), // 2026-03-08T07:00Z
    (1_793_512_800_000, -300), // 2026-11-01T06:00Z
    (1_805_007_600_000, -240),
    (1_825_567_200_000, -300),
    (1_836_457_200_000, -240),
    (1_857_016_800_000, -300),
]);
/// Australia/Lord_Howe 2026-2028: +10:30 / +11:00, a 30-minute change.
const LORD_HOWE: Table = Table(&[
    (1_767_225_600_000, 660),
    (1_775_314_800_000, 630), // 2026-04-04T15:00Z: 02:00 → 01:30
    (1_791_041_400_000, 660), // 2026-10-03T15:30Z: 02:00 → 02:30
    (1_806_764_400_000, 630),
    (1_822_491_000_000, 660),
    (1_838_214_000_000, 630),
    (1_853_940_600_000, 660),
]);
/// Australia/Sydney 2026-2028: southern summer time, in force across the new year.
const SYDNEY: Table = Table(&[
    (1_767_225_600_000, 660),
    (1_775_318_400_000, 600), // 2026-04-04T16:00Z: 03:00 → 02:00
    (1_791_043_200_000, 660), // 2026-10-03T16:00Z: 02:00 → 03:00
    (1_806_768_000_000, 600),
    (1_822_492_800_000, 660),
    (1_838_217_600_000, 600),
    (1_853_942_400_000, 660),
]);
/// America/Santiago 2026-2028: changes at local midnight.
const SANTIAGO: Table = Table(&[
    (1_767_225_600_000, -180),
    (1_775_358_000_000, -240), // 2026-04-05T03:00Z: Sun 00:00 → Sat 23:00
    (1_788_667_200_000, -180), // 2026-09-06T04:00Z: Sun 00:00 → 01:00
    (1_806_807_600_000, -240),
    (1_820_116_800_000, -180),
    (1_838_257_200_000, -240),
    (1_851_566_400_000, -180),
]);
/// Europe/London 2026-2028.
const LONDON: Table = Table(&[
    (1_767_225_600_000, 0),
    (1_774_746_000_000, 60), // 2026-03-29T01:00Z
    (1_792_890_000_000, 0),  // 2026-10-25T01:00Z
    (1_806_195_600_000, 60),
    (1_824_944_400_000, 0),
    (1_837_645_200_000, 60),
    (1_856_394_000_000, 0),
]);

fn spec(json: &str) -> Spec {
    Spec::parse(json).unwrap_or_else(|e| panic!("{json}: {e:?}"))
}

// O4b: the shared vectors give the same answer here as in packages/shared (scheduleSpecError).
#[test]
fn spec_checks_match_the_shared_vectors() {
    let file: Value = serde_json::from_str(include_str!("../../../../packages/shared/test/schedule-spec-vectors.json")).unwrap();
    let steps: Vec<u64> = file["everyHoursSteps"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(steps, EVERY_HOURS_STEPS.iter().map(|n| u64::from(*n)).collect::<Vec<_>>());
    assert_eq!(file["spread"]["maxMs"].as_i64(), Some(MAX_SPREAD_MS));
    assert_eq!(file["spread"]["minGapMs"].as_i64(), Some(MIN_SPREAD_GAP_MS));
    let cases = file["cases"].as_array().unwrap();
    assert!(cases.len() >= 70, "{} cases", cases.len());
    let (mut valid, mut refused) = (0, 0);
    for case in cases {
        let input = &case["input"];
        match (Spec::from_value(input), case["error"].as_str()) {
            (Ok(spec), None) => {
                assert_eq!(spec.to_json(), case["canonical"].as_str().unwrap(), "{input}");
                assert_eq!(Spec::parse(&spec.to_json()), Ok(spec.clone()), "{input}");
                valid += 1;
            }
            (Err(error), Some(code)) => {
                assert_eq!(error.code(), code, "{input}");
                refused += 1;
            }
            (got, want) => panic!("{input}: got {got:?}, want {want:?}"),
        }
    }
    assert!(valid >= 15 && refused >= 50, "{valid} valid, {refused} refused");
}

// O4b: text that is not JSON is refused as not_object; every error has its own code.
#[test]
fn spec_text_and_codes() {
    assert_eq!(Spec::parse(""), Err(SpecError::NotObject));
    assert_eq!(Spec::parse("{\"kind\":\"daily\",\"time\":\"09:00\""), Err(SpecError::NotObject));
    assert_eq!(Spec::parse(" {\"kind\" : \"daily\", \"time\":\"09:00\"} "), Ok(Spec::Daily { time: ClockTime { hour: 9, minute: 0 } }));
    let all = [
        SpecError::NotObject,
        SpecError::UnknownKind,
        SpecError::UnknownField,
        SpecError::MissingField,
        SpecError::BadTime,
        SpecError::BadDays,
        SpecError::BadEveryHours,
        SpecError::BadMinute,
    ];
    let codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
    assert_eq!(
        codes,
        ["not_object", "unknown_kind", "unknown_field", "missing_field", "bad_time", "bad_days", "bad_every_hours", "bad_minute"]
    );
}

// O4b: daylight saving, midnight changes, month ends, leap years and the new year, against values
// computed independently (minute-by-minute scan of ICU's zone data).
#[test]
fn next_and_latest_match_the_reference_table() {
    // (case, zone, spec, anchor, next after anchor, latest at or before anchor)
    let cases: [(&str, &dyn Zone, &str, i64, i64, i64); 29] = [
        // New York: 02:30 is skipped on 2026-03-08 → 03:30 EDT; 01:30 repeats on 2026-11-01 → first pass only.
        ("C01", &NEW_YORK, r#"{"kind":"daily","time":"02:30"}"#, 1_772_884_800_000, 1_772_955_000_000, 1_772_868_600_000),
        ("C02", &NEW_YORK, r#"{"kind":"daily","time":"02:30"}"#, 1_772_955_000_000, 1_773_037_800_000, 1_772_955_000_000),
        ("C03", &NEW_YORK, r#"{"kind":"daily","time":"01:30"}"#, 1_793_448_000_000, 1_793_511_000_000, 1_793_424_600_000),
        ("C04", &NEW_YORK, r#"{"kind":"daily","time":"01:30"}"#, 1_793_511_000_000, 1_793_601_000_000, 1_793_511_000_000),
        ("C05", &NEW_YORK, r#"{"kind":"every_hours","n":1,"minute":30}"#, 1_793_511_000_000, 1_793_518_200_000, 1_793_511_000_000),
        ("C06", &NEW_YORK, r#"{"kind":"every_hours","n":1,"minute":30}"#, 1_772_951_400_000, 1_772_955_000_000, 1_772_951_400_000),
        ("C07", &NEW_YORK, r#"{"kind":"every_hours","n":1,"minute":30}"#, 1_772_955_000_000, 1_772_958_600_000, 1_772_955_000_000),
        ("C08", &NEW_YORK, r#"{"kind":"weekly","days":[7],"time":"02:00"}"#, 1_772_366_400_000, 1_772_953_200_000, 1_772_348_400_000),
        // Lord Howe: a 30-minute change. 02:15 skipped → 02:45; 01:45 repeated → first pass.
        ("C09", &LORD_HOWE, r#"{"kind":"daily","time":"02:15"}"#, 1_790_985_600_000, 1_791_042_300_000, 1_790_955_900_000),
        ("C10", &LORD_HOWE, r#"{"kind":"daily","time":"01:45"}"#, 1_775_260_800_000, 1_775_313_900_000, 1_775_227_500_000),
        // Santiago: the change is at midnight. Sunday 00:30 is skipped → 01:30; Saturday 23:30 repeats.
        ("C11", &SANTIAGO, r#"{"kind":"daily","time":"00:30"}"#, 1_788_609_600_000, 1_788_669_000_000, 1_788_582_600_000),
        ("C12", &SANTIAGO, r#"{"kind":"every_hours","n":12,"minute":0}"#, 1_788_638_400_000, 1_788_667_200_000, 1_788_624_000_000),
        ("C13", &SANTIAGO, r#"{"kind":"daily","time":"23:30"}"#, 1_775_304_000_000, 1_775_356_200_000, 1_775_269_800_000),
        // Sydney: weekdays across the new year (Fri 2027-01-01 counts; the weekend does not).
        ("C14", &SYDNEY, r#"{"kind":"weekdays","time":"09:00"}"#, 1_798_675_200_000, 1_798_754_400_000, 1_798_668_000_000),
        ("C15", &SYDNEY, r#"{"kind":"weekdays","time":"09:00"}"#, 1_798_840_800_000, 1_799_013_600_000, 1_798_754_400_000),
        // Leap years and month ends: 2028-02-29 exists, 2027-02-29 and 2100-02-29 do not.
        ("C16", &UTC, r#"{"kind":"daily","time":"09:00"}"#, 1_835_344_800_000, 1_835_427_600_000, 1_835_341_200_000),
        ("C17", &UTC, r#"{"kind":"daily","time":"09:00"}"#, 1_803_808_800_000, 1_803_891_600_000, 1_803_805_200_000),
        ("C18", &UTC, r#"{"kind":"daily","time":"09:00"}"#, 4_107_492_000_000, 4_107_574_800_000, 4_107_488_400_000),
        ("C19", &UTC, r#"{"kind":"weekly","days":[2],"time":"09:00"}"#, 1_835_136_000_000, 1_835_427_600_000, 1_834_822_800_000),
        ("C20", &UTC, r#"{"kind":"daily","time":"00:00"}"#, 1_769_817_600_000, 1_769_904_000_000, 1_769_817_600_000),
        // Kathmandu (+05:45): local hours, not UTC hours; across the new year.
        ("C21", &KATHMANDU, r#"{"kind":"weekly","days":[1,3,5],"time":"18:45"}"#, 1_798_722_000_000, 1_798_808_400_000, 1_798_635_600_000),
        ("C22", &KATHMANDU, r#"{"kind":"every_hours","n":8,"minute":5}"#, 1_798_741_200_000, 1_798_770_000_000, 1_798_741_200_000),
        // One millisecond before a slot, and the last millisecond of a year.
        ("C23", &UTC, r#"{"kind":"every_hours","n":3,"minute":59}"#, 1_798_761_599_999, 1_798_765_140_000, 1_798_754_340_000),
        ("C24", &UTC, r#"{"kind":"daily","time":"09:00"}"#, 1_780_304_399_999, 1_780_304_400_000, 1_780_218_000_000),
        // Sydney: Sunday 02:30 skipped on 2026-10-04 → 03:30; 02:30 repeated on 2026-04-05 → first pass only.
        ("C25", &SYDNEY, r#"{"kind":"weekly","days":[7],"time":"02:30"}"#, 1_790_985_600_000, 1_791_045_000_000, 1_790_440_200_000),
        ("C26", &SYDNEY, r#"{"kind":"every_hours","n":2,"minute":30}"#, 1_775_311_200_000, 1_775_316_600_000, 1_775_309_400_000),
        ("C29", &SYDNEY, r#"{"kind":"every_hours","n":2,"minute":30}"#, 1_775_316_600_000, 1_775_327_400_000, 1_775_316_600_000),
        // London: the skipped hour falls on a Sunday, so weekdays are untouched; every 6 hours across the repeat.
        ("C27", &LONDON, r#"{"kind":"weekdays","time":"01:30"}"#, 1_774_612_800_000, 1_774_830_600_000, 1_774_575_000_000),
        ("C28", &LONDON, r#"{"kind":"every_hours","n":6,"minute":0}"#, 1_792_882_800_000, 1_792_908_000_000, 1_792_882_800_000),
    ];
    for (name, zone, json, anchor, next, latest) in cases {
        let spec = spec(json);
        assert_eq!(next_after(&spec, zone, anchor), Some(next), "{name} next");
        assert_eq!(latest_at_or_before(&spec, zone, anchor), Some(latest), "{name} latest");
    }
}

// O4b: the instant a wall time resolves to, at both kinds of change and away from them.
#[test]
fn wall_times_resolve_forward_in_a_gap_and_to_the_first_pass_in_a_repeat() {
    let wall = |days: i64, hour: i64, minute: i64| days * DAY_MS + hour * HOUR_MS + minute * MINUTE_MS;
    // 2026-03-08 is wall day 20520; 2026-11-01 is 20758; 2026-10-04 is 20730; 2026-04-05 is 20548.
    assert_eq!(instant_of(&NEW_YORK, wall(20_520, 2, 30)), 1_772_955_000_000); // 03:30 EDT
    assert_eq!(instant_of(&NEW_YORK, wall(20_520, 3, 30)), 1_772_955_000_000); // 03:30 EDT
    assert_eq!(instant_of(&NEW_YORK, wall(20_520, 1, 59)), 1_772_953_140_000); // 01:59 EST
    assert_eq!(instant_of(&NEW_YORK, wall(20_758, 1, 30)), 1_793_511_000_000); // 01:30 EDT (first)
    assert_eq!(instant_of(&NEW_YORK, wall(20_758, 2, 0)), 1_793_516_400_000); // 02:00 EST
    assert_eq!(instant_of(&LORD_HOWE, wall(20_730, 2, 15)), 1_791_042_300_000); // 02:45 +11:00
    assert_eq!(instant_of(&LORD_HOWE, wall(20_548, 1, 45)), 1_775_313_900_000); // 01:45 +11:00 (first)
    assert_eq!(instant_of(&UTC, 0), 0);
    assert_eq!(instant_of(&KATHMANDU, wall(0, 5, 45)), 0);
}

// O4b: the hour the autumn change repeats fires once for every_hours; the skipped one merges.
#[test]
fn every_hours_across_both_changes() {
    let hourly = spec(r#"{"kind":"every_hours","n":1,"minute":30}"#);
    // New York 2026-11-01 00:00 EDT .. 04:00 EST: 00:30, 01:30 (first pass), 02:30, 03:30.
    let fall = slots_between(&hourly, &NEW_YORK, 1_793_505_600_000, 1_793_523_600_000, 100);
    assert_eq!(fall, [1_793_507_400_000, 1_793_511_000_000, 1_793_518_200_000, 1_793_521_800_000]);
    // New York 2026-03-08 00:00 EST .. 05:00 EDT: 00:30, 01:30, then 02:30 → 03:30 (one slot), 04:30.
    let spring = slots_between(&hourly, &NEW_YORK, 1_772_946_000_000, 1_772_960_400_000, 100);
    assert_eq!(spring, [1_772_947_800_000, 1_772_951_400_000, 1_772_955_000_000, 1_772_958_600_000]);
    // Over 2026 the slots are wall times: 8,760 hours, minus the :30 that the one-hour spring
    // change skips (it merges into the next). Lord Howe skips only 02:00-02:30, so it keeps all
    // 8,760, and its 01:30 → 02:30 on the spring day is 30 real minutes; elsewhere slots are at
    // least an hour apart.
    let zones =
        [(&NEW_YORK as &dyn Zone, 8_759, 0), (&SYDNEY, 8_759, 0), (&SANTIAGO, 8_759, 0), (&LONDON, 8_759, 0), (&LORD_HOWE, 8_760, 1)];
    for (zone, slots, short_gaps) in zones {
        let year = slots_between(&hourly, zone, 1_767_225_600_000, 1_798_761_600_000, 10_000);
        assert_eq!(year.len(), slots);
        let gaps: Vec<i64> = year.windows(2).map(|w| w[1] - w[0]).filter(|gap| *gap < HOUR_MS).collect();
        assert_eq!(gaps.len(), short_gaps, "{gaps:?}");
        assert!(gaps.iter().all(|gap| *gap == 30 * MINUTE_MS), "{gaps:?}");
    }
}

// O4b: missed slots are counted exactly and the limit holds.
#[test]
fn slots_between_counts_and_stops_at_the_limit() {
    let daily = spec(r#"{"kind":"daily","time":"09:00"}"#);
    let monday_9 = 1_798_448_400_000; // 2026-12-28T09:00Z, a Monday
    let thursday_9 = monday_9 + 3 * DAY_MS;
    assert_eq!(slots_between(&daily, &UTC, monday_9, thursday_9, 100), [monday_9 + DAY_MS, monday_9 + 2 * DAY_MS, thursday_9]);
    assert_eq!(slots_between(&daily, &UTC, monday_9, thursday_9 - 1, 100).len(), 2);
    assert_eq!(slots_between(&daily, &UTC, monday_9, thursday_9, 2).len(), 2);
    assert!(slots_between(&daily, &UTC, monday_9, monday_9 + DAY_MS - 1, 100).is_empty());
    let weekdays = spec(r#"{"kind":"weekdays","time":"09:00"}"#);
    // Mon 2026-12-28 09:00 → Mon 2027-01-04 09:00: Tue, Wed, Thu, Fri, Mon (not Sat, Sun).
    assert_eq!(slots_between(&weekdays, &UTC, monday_9, monday_9 + 7 * DAY_MS, 100).len(), 5);
}

// O4b: a weekly schedule on all seven days is the daily one; weekdays is weekly 1-5.
#[test]
fn equivalent_shapes_name_the_same_slots() {
    let pairs = [
        (r#"{"kind":"weekly","days":[1,2,3,4,5,6,7],"time":"02:30"}"#, r#"{"kind":"daily","time":"02:30"}"#),
        (r#"{"kind":"weekly","days":[1,2,3,4,5],"time":"01:30"}"#, r#"{"kind":"weekdays","time":"01:30"}"#),
        (r#"{"kind":"every_hours","n":12,"minute":0}"#, r#"{"kind":"every_hours","n":12,"minute":0}"#),
    ];
    for (a, b) in pairs {
        let (a, b) = (spec(a), spec(b));
        for zone in [&NEW_YORK as &dyn Zone, &LORD_HOWE, &SYDNEY, &SANTIAGO, &LONDON, &KATHMANDU] {
            let from = 1_767_225_600_000;
            let to = from + 400 * DAY_MS;
            assert_eq!(slots_between(&a, zone, from, to, 1_000), slots_between(&b, zone, from, to, 1_000));
        }
    }
}

// O4b: ISO weekdays of known dates.
#[test]
fn iso_weekdays() {
    assert_eq!(iso_weekday(0), 4); // 1970-01-01 Thursday
    assert_eq!(iso_weekday(20_808), 1); // 2026-12-21 Monday
    assert_eq!(iso_weekday(20_813), 6); // 2026-12-26 Saturday
    assert_eq!(iso_weekday(20_814), 7); // 2026-12-27 Sunday
    assert_eq!(iso_weekday(21_243), 2); // 2028-02-29 Tuesday
    assert_eq!(iso_weekday(-1), 3); // 1969-12-31 Wednesday
}

// O4b: the spread equals Orca's for the same ids (values computed with Orca's own idFraction).
#[test]
fn spread_matches_orca() {
    let vectors = [
        ("", 120_405),
        ("a", 18_634),
        ("auto-a", 178_616),
        ("auto-0", 45_720),
        ("sch_0123456789abcdef", 167_051),
        ("sch_0000000000000000", 143_249),
        ("sch_ffffffffffffffff", 118_673),
        ("定时", 41_478),
        ("😀", 74_898),
        ("sch-1", 9_145),
        ("sch-2", 47_400),
        ("sch-3", 59_270),
    ];
    for (id, want) in vectors {
        assert_eq!(id_spread_ms(id), want, "{id:?}");
        assert_eq!(spread_for_gap(id, MIN_SPREAD_GAP_MS), want, "{id:?}");
        assert_eq!(spread_for_gap(id, MIN_SPREAD_GAP_MS - 1), 0, "{id:?}");
    }
    // Every v1 shape is at least an hour apart, so it always gets its spread, the same at every slot.
    let hourly = spec(r#"{"kind":"every_hours","n":1,"minute":0}"#);
    for slot in slots_between(&hourly, &NEW_YORK, 1_772_946_000_000, 1_772_946_000_000 + 2 * DAY_MS, 100) {
        assert_eq!(spread_ms("auto-a", &hourly, &NEW_YORK, slot), 178_616);
    }
}

// O4b: sequential ids spread across the whole window (Orca's own check).
#[test]
fn spread_is_even_for_sequential_ids() {
    let offsets: Vec<i64> = (0..3000).map(|i| id_spread_ms(&format!("sch-{i}"))).collect();
    assert!(offsets.iter().all(|o| (0..MAX_SPREAD_MS).contains(o)));
    for slice in 0..6 {
        let n = offsets.iter().filter(|o| **o / (MAX_SPREAD_MS / 6) == slice).count();
        assert!(n > 400, "slice {slice}: {n}");
    }
}

// O4b: the host's zone gives a sane answer for every shape (no assumption about which zone it is).
#[test]
fn host_zone_answers_for_every_shape() {
    let shapes = [
        r#"{"kind":"daily","time":"02:30"}"#,
        r#"{"kind":"weekdays","time":"00:00"}"#,
        r#"{"kind":"weekly","days":[7],"time":"01:30"}"#,
        r#"{"kind":"every_hours","n":1,"minute":0}"#,
    ];
    let mut anchor = 1_767_225_600_000; // 2026-01-01T00:00Z
    while anchor < 1_861_920_000_000 {
        for json in shapes {
            let spec = spec(json);
            let next = next_after(&spec, &HostZone, anchor).unwrap();
            assert!(next > anchor && next - anchor <= 8 * DAY_MS, "{json} after {anchor}: {next}");
            assert_eq!(latest_at_or_before(&spec, &HostZone, next), Some(next), "{json} at {next}");
            let latest = latest_at_or_before(&spec, &HostZone, anchor).unwrap();
            assert!(latest <= anchor && anchor - latest <= 8 * DAY_MS, "{json} before {anchor}: {latest}");
            assert_eq!(next_after(&spec, &HostZone, latest), Some(next), "{json} around {anchor}");
        }
        anchor += 5 * DAY_MS + 17 * MINUTE_MS;
    }
}

// O4b: nothing here reads a clock; every instant is a parameter.
#[test]
fn the_schedule_maths_reads_no_clock() {
    let sources = [include_str!("spec.rs"), include_str!("occurrence.rs")];
    for source in sources {
        let code: String = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        for word in ["now_ms", "SystemTime", "Instant", "::now(", "Local::now", "Utc::now", "today("] {
            assert!(!code.contains(word), "{word}");
        }
    }
}
