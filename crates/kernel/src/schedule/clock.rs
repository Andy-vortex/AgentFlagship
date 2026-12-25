//! The clock switch for tests of the finished program: `AGENTHUB_SCHEDULE_TEST_CLOCK` is
//! `<offset>,<every>` in milliseconds. Scheduled tasks then read a clock that is `offset` ahead of
//! the machine's (behind, when negative) and look for due tasks every `every`. It moves only when a
//! sentence is posted, never what may be posted.

use std::sync::LazyLock;

const TEST_CLOCK_ENV: &str = "AGENTHUB_SCHEDULE_TEST_CLOCK";

static TEST_CLOCK: LazyLock<Option<(i64, u64)>> = LazyLock::new(|| parse(&std::env::var(TEST_CLOCK_ENV).ok()?));

fn parse(text: &str) -> Option<(i64, u64)> {
    let (offset, every) = text.split_once(',')?;
    let every = every.trim().parse().ok().filter(|ms| *ms >= 10)?;
    Some((offset.trim().parse().ok()?, every))
}

pub fn offset_ms() -> i64 {
    TEST_CLOCK.map_or(0, |(offset, _)| offset)
}

pub fn loop_ms(usual: i64) -> u64 {
    TEST_CLOCK.map_or(usual.unsigned_abs(), |(_, every)| every)
}

/// Now, on the clock schedules are read on.
pub fn now_ms() -> i64 {
    crate::util::now_ms() + offset_ms()
}

#[cfg(test)]
mod tests {
    // O4d: a switch that is not understood is no switch.
    #[test]
    fn the_test_clock_is_read_or_ignored() {
        assert_eq!(super::parse("3600000,50"), Some((3_600_000, 50)));
        assert_eq!(super::parse("-5, 100"), Some((-5, 100)));
        for text in ["", "5", "5,", "x,50", "5,-1", "5,0", "5,9"] {
            assert_eq!(super::parse(text), None, "{text}");
        }
    }
}
