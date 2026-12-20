//! Pure subtree-scan and drain-confirmation logic for the macOS pipe shim (MSH-R).
//!
//! Kept in `common` (no system calls, compiled on every platform) so the macOS token-read
//! completeness rules and the two-consecutive-empty-scan drain rule are unit-tested on Windows
//! and Linux as well as macOS.

use std::collections::HashSet;

use super::identity::{Identity, Pid, StartTime};
use super::token::Token;
use super::tree::{ProcessRecord, descendants};

/// Platform-neutral snapshot of one process row for [`scan_macos_subtree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanEntry {
    pub pid: Pid,
    pub ppid: Pid,
    pub pgid: Pid,
    pub sid: Option<Pid>,
    pub uid: u32,
    pub start: StartTime,
    pub zombie: bool,
}

impl ScanEntry {
    fn record(&self) -> ProcessRecord {
        ProcessRecord { pid: self.pid, ppid: self.ppid, start: (self.start != StartTime(0)).then_some(self.start) }
    }

    fn identity(&self) -> Identity {
        Identity::new(self.pid, self.start)
    }
}

/// Outcome of reading one process's environment for a containment token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRead {
    /// Environment was read and contained this token.
    Token(Token),
    /// Environment was read and contained no containment token.
    NoToken,
    /// Process exited between the table snapshot and the environment read (`ESRCH` / `NotFound`).
    Gone,
    /// Reading the environment failed (`EPERM` / `EACCES` / `EINVAL` / etc.).
    Error,
}

/// Result of one macOS shim subtree scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubtreeScan {
    /// Live members belonging to this shim (subtree, process group, session, or token).
    pub members: Vec<Identity>,
    /// True only when the whole process table was readable (`table_unreadable == 0`) AND no
    /// same-user, non-zombie, unclaimed candidate starting at or after `not_before` failed token
    /// reading.
    pub complete: bool,
    /// Unclaimed same-user non-zombie candidates whose token could not be read. Never signalled,
    /// but their presence prevents the scan from being reported as complete.
    pub unreadable: Vec<Identity>,
}

/// Pure member-and-completeness decision for the macOS pipe shim's `subtree()` scan.
///
/// Rules:
/// - Zombies and `shim_pid` itself are skipped (a zombie's `KERN_PROCARGS2` is routinely
///   unreadable; it runs no code and holds no working directory).
/// - Live processes in `shim_pid`'s descendant tree, process group, or session are claimed
///   directly without reading their environment.
/// - Any remaining live process with `e.uid == uid`, a known start time (`e.start != StartTime(0)`)
///   not earlier than `not_before` is checked via `read_token`:
///   - `TokenRead::Token(t)` matching `token` claims it as a member.
///   - `TokenRead::Token(_)` (different token), `TokenRead::NoToken`, and `TokenRead::Gone`
///     neither claim it nor affect completeness.
///   - `TokenRead::Error` records it in `unreadable` (never signalled) and makes `complete = false`,
///     so the shim keeps polling within its drain budget instead of falsely reporting `drained: true`.
pub fn scan_macos_subtree(
    entries: &[ScanEntry],
    table_unreadable: usize,
    shim_pid: Pid,
    uid: u32,
    token: Token,
    not_before: Option<StartTime>,
    mut read_token: impl FnMut(Pid) -> TokenRead,
) -> SubtreeScan {
    let records: Vec<ProcessRecord> = entries.iter().map(ScanEntry::record).collect();
    let subtree: HashSet<Pid> = descendants(shim_pid, &records).iter().map(|r| r.pid).collect();

    let mut members = Vec::new();
    let mut unreadable = Vec::new();

    for e in entries {
        if e.zombie || e.pid == shim_pid {
            continue;
        }
        if subtree.contains(&e.pid) || e.pgid == shim_pid || e.sid == Some(shim_pid) {
            members.push(e.identity());
            continue;
        }
        if e.uid == uid && e.start != StartTime(0) && not_before.is_none_or(|t| e.start >= t) {
            match read_token(e.pid) {
                TokenRead::Token(t) if t == token => members.push(e.identity()),
                TokenRead::Token(_) | TokenRead::NoToken | TokenRead::Gone => {}
                TokenRead::Error => unreadable.push(e.identity()),
            }
        }
    }

    let complete = table_unreadable == 0 && unreadable.is_empty();
    SubtreeScan { members, complete, unreadable }
}

/// Tracks consecutive complete empty scans required before confirming a tree is drained (M1).
///
/// An incomplete scan (for example when `KERN_PROCARGS2` fails on a candidate process) never
/// advances the count and resets it to zero.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DrainConfirm {
    empty_scans: u8,
}

impl DrainConfirm {
    /// Records one scan's outcome. Returns `true` once two consecutive scans are both empty and
    /// complete.
    pub fn record(&mut self, members_empty: bool, complete: bool) -> bool {
        if members_empty && complete {
            self.empty_scans = self.empty_scans.saturating_add(1);
            self.empty_scans >= 2
        } else {
            self.empty_scans = 0;
            false
        }
    }

    /// Number of consecutive complete empty scans observed so far.
    #[cfg(test)]
    pub fn streak(&self) -> u8 {
        self.empty_scans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIM: Pid = 100;
    const UID: u32 = 501;
    const T0: StartTime = StartTime(1_000);

    fn tok(byte: u8) -> Token {
        Token::parse(&format!("{byte:02x}").repeat(16)).unwrap()
    }

    fn proc_row(pid: Pid, ppid: Pid, pgid: Pid, sid: Option<Pid>, uid: u32, start: u64, zombie: bool) -> ScanEntry {
        ScanEntry { pid, ppid, pgid, sid, uid, start: StartTime(start), zombie }
    }

    #[test]
    fn claims_subtree_group_session_and_token_without_reading_claimed_envs() {
        let mine = tok(0xAA);
        let entries = [
            proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false),
            // Direct child in subtree.
            proc_row(101, SHIM, SHIM, Some(1), UID, 1_001, false),
            // Grandchild in subtree (even after setsid).
            proc_row(102, 101, 102, Some(102), UID, 1_002, false),
            // Orphaned in same process group.
            proc_row(103, 1, SHIM, Some(1), UID, 1_003, false),
            // Orphaned in same session.
            proc_row(104, 1, 104, Some(SHIM), UID, 1_004, false),
            // Orphaned setsid grandchild carrying our token.
            proc_row(105, 1, 105, Some(105), UID, 1_005, false),
        ];

        let mut env_asked = Vec::new();
        let scan = scan_macos_subtree(&entries, 0, SHIM, UID, mine, Some(T0), |pid| {
            env_asked.push(pid);
            if pid == 105 { TokenRead::Token(mine) } else { TokenRead::NoToken }
        });

        let pids: Vec<Pid> = scan.members.iter().map(|id| id.pid).collect();
        assert_eq!(pids, vec![101, 102, 103, 104, 105]);
        assert!(scan.complete);
        assert!(scan.unreadable.is_empty());
        // Only the unclaimed detached process was asked for its token.
        assert_eq!(env_asked, vec![105]);
    }

    #[test]
    fn token_read_error_on_same_user_non_zombie_candidate_marks_scan_incomplete() {
        let mine = tok(0xBB);
        let entries = [
            proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false),
            // Detached same-user process started at/after T0 whose KERN_PROCARGS2 fails (e.g. EINVAL in execve).
            proc_row(200, 1, 200, Some(200), UID, 1_050, false),
        ];

        let scan = scan_macos_subtree(&entries, 0, SHIM, UID, mine, Some(T0), |pid| {
            assert_eq!(pid, 200);
            TokenRead::Error
        });

        assert!(scan.members.is_empty(), "unreadable candidate must not be signalled");
        assert!(!scan.complete, "unreadable candidate must mark scan incomplete");
        assert_eq!(scan.unreadable, vec![Identity::new(200, StartTime(1_050))]);
    }

    #[test]
    fn readable_without_token_other_token_and_gone_keep_scan_complete() {
        let mine = tok(0xCC);
        let other = tok(0xDD);
        let entries = [
            proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false),
            proc_row(201, 1, 201, Some(201), UID, 1_010, false),
            proc_row(202, 1, 202, Some(202), UID, 1_020, false),
            proc_row(203, 1, 203, Some(203), UID, 1_030, false),
        ];

        let scan = scan_macos_subtree(&entries, 0, SHIM, UID, mine, Some(T0), |pid| match pid {
            201 => TokenRead::NoToken,
            202 => TokenRead::Token(other),
            203 => TokenRead::Gone,
            _ => unreachable!(),
        });

        assert!(scan.members.is_empty());
        assert!(scan.complete);
        assert!(scan.unreadable.is_empty());
    }

    #[test]
    fn zombie_older_process_and_other_user_do_not_mark_scan_incomplete() {
        let mine = tok(0xEE);
        let entries = [
            proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false),
            // Same-user zombie started after T0: must be ignored, not read.
            proc_row(301, 1, 301, Some(301), UID, 1_010, true),
            // Same-user process started before T0: must be ignored.
            proc_row(302, 1, 302, Some(302), UID, 999, false),
            // Another user's process started after T0: must be ignored.
            proc_row(303, 1, 303, Some(303), 0, 1_020, false),
            // Unknown start time (0): must be ignored.
            proc_row(304, 1, 304, Some(304), UID, 0, false),
        ];

        let scan = scan_macos_subtree(&entries, 0, SHIM, UID, mine, Some(T0), |pid| {
            panic!("should not read token for filtered/zombie pid {pid}");
        });

        assert!(scan.members.is_empty());
        assert!(scan.complete);
        assert!(scan.unreadable.is_empty());
    }

    #[test]
    fn table_unreadable_marks_scan_incomplete_even_with_no_token_errors() {
        let mine = tok(0xFF);
        let entries = [proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false)];
        let scan = scan_macos_subtree(&entries, 1, SHIM, UID, mine, Some(T0), |_| TokenRead::NoToken);
        assert!(scan.members.is_empty());
        assert!(!scan.complete);
    }

    #[test]
    fn drain_confirm_requires_two_consecutive_complete_empty_scans() {
        let mut confirm = DrainConfirm::default();
        // First complete empty scan is not enough.
        assert!(!confirm.record(true, true));
        assert_eq!(confirm.streak(), 1);
        // An incomplete empty scan (e.g. transient KERN_PROCARGS2 error) resets the streak.
        assert!(!confirm.record(true, false));
        assert_eq!(confirm.streak(), 0);
        // Persistent incomplete scans never confirm.
        for _ in 0..5 {
            assert!(!confirm.record(true, false));
            assert_eq!(confirm.streak(), 0);
        }
        // Next round resolves token -> member found (non-empty) keeps streak at 0.
        assert!(!confirm.record(false, true));
        assert_eq!(confirm.streak(), 0);
        // After member is killed, two consecutive complete empty scans confirm.
        assert!(!confirm.record(true, true));
        assert_eq!(confirm.streak(), 1);
        assert!(confirm.record(true, true));
        assert_eq!(confirm.streak(), 2);
    }
}
