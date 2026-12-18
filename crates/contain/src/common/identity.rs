//! Process identity: a pid alone can be reused, a pid together with the process start time names
//! one process (design 1.3, 5).

use serde::{Deserialize, Serialize};

/// An operating-system process id. Always the unsigned form; platform modules convert.
pub type Pid = u32;

/// When a process started, in the platform's own unit. Values are only comparable with values from
/// the same platform (and, on Linux, the same boot):
///
/// - Linux: field 22 of `/proc/<pid>/stat` (clock ticks since boot);
/// - macOS: `pbi_start_tvsec * 1_000_000 + pbi_start_tvusec` (microseconds since the epoch);
/// - Windows: the creation `FILETIME` of `GetProcessTimes` as one `u64` (100 ns since 1601).
///
/// A later start is a larger value on every platform, so `<`/`>=` mean "started before"/"not
/// before".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StartTime(pub u64);

/// One process: its pid and its start time. Two `Identity` values are the same process exactly when
/// both fields are equal; a pid that was reused has a different start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Identity {
    pub pid: Pid,
    pub start: StartTime,
}

impl Identity {
    pub fn new(pid: Pid, start: StartTime) -> Self {
        Self { pid, start }
    }
}

/// The identity check made right before acting on a process (design 5, 7.3 "身份复核"): `observed`
/// is the start time read now for `expected.pid` (`None` when the pid no longer exists or cannot be
/// read). Only an exact match allows a signal; anything else, including an unreadable process,
/// refuses.
pub fn same_process(expected: &Identity, observed: Option<StartTime>) -> bool {
    observed == Some(expected.start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_different_or_missing_start_time_refuses() {
        let id = Identity::new(4242, StartTime(1000));
        assert!(same_process(&id, Some(StartTime(1000))));
        assert!(!same_process(&id, Some(StartTime(1001))), "pid reused by a later process");
        assert!(!same_process(&id, Some(StartTime(999))), "an earlier start is not the same process either");
        assert!(!same_process(&id, None), "gone or unreadable");
    }

    #[test]
    fn start_times_order_by_start() {
        assert!(StartTime(5) < StartTime(6));
        let json = serde_json::to_string(&Identity::new(7, StartTime(9))).unwrap();
        assert_eq!(json, r#"{"pid":7,"start":9}"#);
    }
}
