//! Pure subtree-scan and drain-confirmation logic for the macOS pipe shim (MSH-R).
//!
//! Kept in `common` (no system calls, compiled on every platform) so the macOS token-read
//! completeness rules and the two-consecutive-empty-scan drain rule are unit-tested on Windows
//! and Linux as well as macOS.

use std::collections::HashSet;
use std::io;

use super::closing::Closing;
use super::identity::{Identity, Pid, StartTime};
use super::lineage::{Kin, Kinship};
use super::stop::Reading;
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
    /// The environment was not given: reading it failed (`EPERM` / `EACCES` / `EINVAL` / etc.), or
    /// the system left it out of an otherwise successful answer (macOS with System Integrity
    /// Protection, for its own programs).
    Error,
}

impl TokenRead {
    /// Sorts the result of `posix::read_token`.
    pub fn from_result(read: io::Result<Option<Token>>) -> Self {
        /// `ESRCH`, the same on Linux and macOS.
        const NO_SUCH_PROCESS: i32 = 3;
        match read {
            Ok(Some(token)) => TokenRead::Token(token),
            Ok(None) => TokenRead::NoToken,
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(NO_SUCH_PROCESS) => TokenRead::Gone,
            Err(_) => TokenRead::Error,
        }
    }
}

/// Whose a process outside the subtree, group and session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    /// Positive evidence that it is ours: the only answer that allows a signal.
    Ours,
    /// Positive evidence that it is not ours.
    NotOurs,
    /// Neither: never signalled, and the tree is not confirmed empty while it lives.
    Unknown,
}

/// The one rule for processes outside the subtree, group and session, used by the macOS shim
/// ([`scan_macos_subtree`]) and by the kernel's own scan (`posix::collect_claims_with`). `read` is
/// `None` for a process whose environment is not even asked for (another user's).
///
/// - Our token, or descent, is evidence that it is ours. Descent also counts when the environment
///   was read and our token is not in it: a program may drop the variable for what it starts.
/// - That it is not ours takes evidence as well: known descent from someone else, or the token of
///   another containment. An environment without any token is none, unless nobody records descent
///   ([`Kin::NoRecord`]).
/// - Another user's process of unknown descent is ignored (`open-questions.md` 30).
pub fn attribute(read: Option<TokenRead>, ours: impl Fn(&Token) -> bool, kin: impl FnOnce() -> Kin) -> Attribution {
    match read {
        Some(TokenRead::Token(t)) if ours(&t) => return Attribution::Ours,
        Some(TokenRead::Gone) => return Attribution::NotOurs,
        _ => {}
    }
    match (kin(), read) {
        (Kin::Ours, _) => Attribution::Ours,
        (Kin::Stranger | Kin::Gone, _) => Attribution::NotOurs,
        (Kin::Unknown | Kin::NoRecord, None | Some(TokenRead::Token(_))) => Attribution::NotOurs,
        (Kin::NoRecord, Some(TokenRead::NoToken)) => Attribution::NotOurs,
        (Kin::Unknown | Kin::NoRecord, _) => Attribution::Unknown,
    }
}

/// Whether a process that turned up while the others were judged is proven to be somebody else's. Stricter than
/// [`attribute`]: one that has exited, or that another user runs, is not proven to be anybody's by that. Nobody is
/// signalled for the answer; without proof the scan does not count. `joined`: it is in our group or session, and whoever is
/// there is a member, whatever else is known of it.
pub fn proven_stranger(joined: bool, read: Option<TokenRead>, ours: impl Fn(&Token) -> bool, kin: impl FnOnce() -> Kin) -> bool {
    match read {
        _ if joined => false,
        Some(TokenRead::Token(t)) if ours(&t) => false,
        Some(TokenRead::Token(_)) => matches!(kin(), Kin::Stranger | Kin::Unknown | Kin::NoRecord),
        _ => kin() == Kin::Stranger,
    }
}

/// [`attribute`], and whether it is also proven to be somebody else's: that it is not taken for ours is no proof.
pub fn whose(read: Option<TokenRead>, ours: impl Fn(&Token) -> bool, kin: impl FnOnce() -> Kin) -> (Attribution, bool) {
    let mut known = None;
    let whose = attribute(read, &ours, || *known.insert(kin()));
    let proven = whose == Attribution::NotOurs && proven_stranger(false, read, &ours, || known.unwrap_or(Kin::Unknown));
    (whose, proven)
}

/// What a token read says about the descent of the process, for its children.
pub fn kin_by_token(read: TokenRead, ours: impl Fn(&Token) -> bool) -> Option<Kin> {
    match read {
        TokenRead::Token(t) if ours(&t) => Some(Kin::Ours),
        TokenRead::Token(_) => Some(Kin::Stranger),
        TokenRead::NoToken | TokenRead::Gone | TokenRead::Error => None,
    }
}

/// Result of one macOS shim subtree scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubtreeScan {
    /// Live members belonging to this shim (subtree, process group, session, token or descent).
    pub members: Vec<Identity>,
    /// True only when the whole process table was readable (`table_unreadable == 0`) AND
    /// `unreadable` is empty.
    pub complete: bool,
    /// Unclaimed same-user non-zombie candidates without a token (none in the environment, or the
    /// environment was not given) and about whose descent nothing is known. Never signalled, but their presence prevents the scan from being
    /// reported as complete.
    pub unreadable: Vec<Identity>,
    /// Those of the others who are proven to be somebody else's ([`proven_stranger`]), or are older than the containment.
    pub strangers: HashSet<Pid>,
}

impl SubtreeScan {
    /// For [`super::stop::stop_tree`]; `stopped` are the processes that stand. Only members are ever signalled; with
    /// anybody about whom nothing is known the tree is not called stopped. `closed` as in [`Reading::new`].
    pub fn reading(self, stopped: &HashSet<Pid>, closed: impl FnOnce() -> Closing) -> Reading {
        Reading::new(self.members.into_iter().map(|id| (id, stopped.contains(&id.pid))).collect(), self.complete, closed)
    }
}

/// Pure member-and-completeness decision for the macOS pipe shim's `subtree()` scan.
///
/// Rules:
/// - Zombies and `shim_pid` itself are skipped (a zombie's `KERN_PROCARGS2` is routinely
///   unreadable; it runs no code and holds no working directory).
/// - Live processes in `shim_pid`'s descendant tree, process group, or session are claimed
///   directly without reading their environment.
/// - Any remaining live process with `e.uid == uid` that did not start earlier than `not_before`, or
///   whose start time could not be read (`StartTime(0)`, never signalled), is checked via
///   `read_token`:
///   - `TokenRead::Token(t)` matching `token` claims it as a member.
///   - `TokenRead::Gone` neither claims it nor affects completeness.
///   - Anything else leaves it to `kinship` ([`attribute`]): a descendant is a member, a process
///     known not to be one is ignored, and one nothing is known about is recorded in `unreadable`
///     (never signalled) and makes `complete = false`, so the shim keeps polling within its drain
///     budget instead of falsely reporting `drained: true`. With another containment's token it is
///     ignored instead; without a record of descent ([`Kin::NoRecord`]) also with no token.
/// - A process of another user is a member when `kinship` says it is a descendant (it cannot be
///   signalled, so it keeps the tree from being reported empty), and ignored otherwise.
#[allow(clippy::too_many_arguments)]
pub fn scan_macos_subtree(
    entries: &[ScanEntry],
    table_unreadable: usize,
    shim_pid: Pid,
    uid: u32,
    token: Token,
    not_before: Option<StartTime>,
    mut read_token: impl FnMut(Pid) -> TokenRead,
    kinship: &mut dyn Kinship,
) -> SubtreeScan {
    let records: Vec<ProcessRecord> = entries.iter().map(ScanEntry::record).collect();
    let subtree: HashSet<Pid> = descendants(shim_pid, &records).iter().map(|r| r.pid).collect();
    let ours = |t: &Token| *t == token;

    // First what group, session and environments say, so that descent can build on all of it.
    enum Found {
        Claimed,
        /// Not asked for its environment when `None`.
        Open(Option<TokenRead>),
    }
    let mut found: Vec<(Identity, Found)> = Vec::new();
    let mut strangers = HashSet::new();
    for e in entries {
        if e.zombie || e.pid == shim_pid {
            continue;
        }
        if subtree.contains(&e.pid) || e.pgid == shim_pid || e.sid == Some(shim_pid) {
            kinship.learn(&e.identity(), Kin::Ours);
            found.push((e.identity(), Found::Claimed));
        } else if e.uid != uid {
            found.push((e.identity(), Found::Open(None)));
        } else if e.start == StartTime(0) || not_before.is_none_or(|t| e.start >= t) {
            let read = read_token(e.pid);
            if let Some(kin) = kin_by_token(read, ours) {
                kinship.learn(&e.identity(), kin);
            }
            found.push((e.identity(), Found::Open(Some(read))));
        } else {
            strangers.insert(e.pid);
        }
    }

    let mut members = Vec::new();
    let mut unreadable = Vec::new();
    for (id, found) in found {
        let whose = match found {
            Found::Claimed => Attribution::Ours,
            Found::Open(read) => {
                let (whose, proven) = whose(read, ours, || kinship.kin(&id));
                if proven {
                    strangers.insert(id.pid);
                }
                whose
            }
        };
        match whose {
            Attribution::Ours => members.push(id),
            Attribution::NotOurs => {}
            Attribution::Unknown => unreadable.push(id),
        }
    }

    let complete = table_unreadable == 0 && unreadable.is_empty();
    SubtreeScan { members, complete, unreadable, strangers }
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

/// Whether a tree is gone, and who is left. `look` says who is there and whether that is everybody; that nobody is takes
/// two looks on end, like the end of a drain: a process that was just starting another one when it was killed may show it
/// only after the first.
pub fn confirmed_gone(mut look: impl FnMut() -> (Vec<Pid>, bool)) -> (bool, Vec<Pid>) {
    let mut confirm = DrainConfirm::default();
    loop {
        let (left, complete) = look();
        if !left.is_empty() || !complete {
            return (false, left);
        }
        if confirm.record(true, true) {
            return (true, left);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::common::lineage::{Ledger, Look, NoKinship, Sight};
    use crate::common::procargs::token_in;

    /// The scan without any evidence of descent.
    fn scan_macos_subtree(
        entries: &[ScanEntry],
        table_unreadable: usize,
        shim_pid: Pid,
        uid: u32,
        token: Token,
        not_before: Option<StartTime>,
        read_token: impl FnMut(Pid) -> TokenRead,
    ) -> SubtreeScan {
        super::scan_macos_subtree(entries, table_unreadable, shim_pid, uid, token, not_before, read_token, &mut NoKinship)
    }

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

    /// A pause and a resume go by this scan. The system's own programs that left the session have no token to show.
    #[test]
    fn a_descendant_without_a_token_is_stopped_and_one_nobody_knows_is_not_and_is_not_passed_over() {
        struct Descent;
        impl Kinship for Descent {
            fn learn(&mut self, _: &Identity, _: Kin) {}
            fn kin(&mut self, id: &Identity) -> Kin {
                match id.pid {
                    105 => Kin::Ours,
                    106 => Kin::Stranger,
                    _ => Kin::Unknown,
                }
            }
        }
        let known = [
            proc_row(SHIM, 1, SHIM, Some(1), UID, 1_000, false),
            proc_row(101, SHIM, SHIM, Some(1), UID, 1_001, false),
            proc_row(105, 1, 105, Some(105), UID, 1_005, false), // a descendant
            proc_row(106, 1, 106, Some(106), UID, 1_006, false), // the user's own
        ];
        let unknown = [&known[..], &[proc_row(107, 1, 107, Some(107), UID, 1_007, false)]].concat();
        for (entries, done) in [(&known[..], Ok(2)), (&unknown[..], Err("有进程看不出是不是它的".to_string()))] {
            for read in [TokenRead::Error, TokenRead::NoToken] {
                let scan = || super::scan_macos_subtree(entries, 0, SHIM, UID, tok(0xAA), Some(T0), |_| read, &mut Descent);
                let stopped = std::cell::RefCell::new(HashSet::new());
                let mut looks = 5;
                let ended = crate::common::stop::stop_tree(
                    || Ok(scan().reading(&stopped.borrow(), || Closing::Closed)),
                    |ids| {
                        stopped.borrow_mut().extend(ids.iter().map(|id| id.pid));
                        0
                    },
                    |_| {
                        looks -= 1;
                        looks > 0
                    },
                );
                assert_eq!(ended, done, "{read:?}");
                assert_eq!(stopped.into_inner(), HashSet::from([101, 105]), "{read:?}");
                // And these are the ones that a resume signals.
                assert_eq!(scan().members.iter().map(|id| id.pid).collect::<Vec<_>>(), [101, 105], "{read:?}");
            }
        }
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

    #[test]
    fn a_tree_is_gone_after_two_looks_on_end_that_found_nobody() {
        type Looks = &'static [(&'static [Pid], bool)];
        let cases: [(Looks, (bool, Vec<Pid>), usize); 5] = [
            (&[(&[], true), (&[], true)], (true, vec![]), 2),
            (&[(&[], true), (&[7], true)], (false, vec![7]), 2),
            (&[(&[], true), (&[], false)], (false, vec![]), 2),
            (&[(&[], false)], (false, vec![]), 1),
            (&[(&[7, 8], true)], (false, vec![7, 8]), 1),
        ];
        for (looks, said, taken) in cases {
            let mut left = looks.iter();
            let got = confirmed_gone(|| left.next().map(|(pids, complete)| (pids.to_vec(), *complete)).expect("no more looks than that"));
            assert_eq!((got, looks.len() - left.len()), (said, taken), "{looks:?}");
        }
    }

    /// Whoever had exited when he was asked for, and another user's process of which nothing is known, are not taken for ours;
    /// neither is proven to be somebody else's by that.
    #[test]
    fn not_to_be_ours_is_no_proof_of_being_somebody_elses() {
        let [mine, other] = ["aa", "bb"].map(|byte| Token::parse(&byte.repeat(16)).unwrap());
        let ours = |t: &Token| *t == mine;
        let theirs = Some(TokenRead::Token(other));
        for (read, kin, said) in [
            (Some(TokenRead::Gone), Kin::Stranger, (Attribution::NotOurs, false)),
            (Some(TokenRead::Error), Kin::Gone, (Attribution::NotOurs, false)),
            (theirs, Kin::Gone, (Attribution::NotOurs, false)),
            (None, Kin::Unknown, (Attribution::NotOurs, false)),
            (None, Kin::Gone, (Attribution::NotOurs, false)),
            (None, Kin::Stranger, (Attribution::NotOurs, true)),
            (Some(TokenRead::Error), Kin::Stranger, (Attribution::NotOurs, true)),
            (theirs, Kin::Unknown, (Attribution::NotOurs, true)),
            (theirs, Kin::Ours, (Attribution::Ours, false)),
            (Some(TokenRead::NoToken), Kin::Unknown, (Attribution::Unknown, false)),
        ] {
            assert_eq!(whose(read, ours, || kin), said, "{read:?}, {kin:?}");
        }

        struct Says(HashMap<Pid, Kin>);
        impl Kinship for Says {
            fn learn(&mut self, _: &Identity, _: Kin) {}
            fn kin(&mut self, id: &Identity) -> Kin {
                self.0[&id.pid]
            }
        }
        let row = |pid, uid, start| ScanEntry { pid, ppid: 1, pgid: pid, sid: Some(pid), uid, start: StartTime(start), zombie: false };
        // 5 is older than the containment; 6 exits before it is asked for; 7 and 8 are another user's; 9 is the user's own.
        let rows = [row(5, 501, 10), row(6, 501, 30), row(7, 0, 30), row(8, 0, 30), row(9, 501, 30)];
        let read = |pid| if pid == 6 { TokenRead::Gone } else { TokenRead::Error };
        let mut says = Says(HashMap::from([(6, Kin::Gone), (7, Kin::Unknown), (8, Kin::Stranger), (9, Kin::Stranger)]));
        let scan = super::scan_macos_subtree(&rows, 0, 99, 501, mine, Some(StartTime(20)), read, &mut says);
        assert!(scan.complete && scan.members.is_empty(), "{scan:?}");
        assert_eq!(scan.strangers, HashSet::from([5, 8, 9]));
    }

    /// A made-up Mac: the process table, what `KERN_PROCARGS2` gives for each process, and the
    /// numbers the kernel gave it. Read through the same functions as the real one.
    struct Mac {
        rows: Vec<ScanEntry>,
        procargs: HashMap<Pid, Vec<u8>>,
        sights: HashMap<Pid, Sight>,
        /// Processes whose numbers cannot be read, with the error.
        refused: HashMap<Pid, i32>,
        ledger: Ledger,
    }

    impl Kinship for Mac {
        fn learn(&mut self, id: &Identity, kin: Kin) {
            if let Some(sight) = self.sights.get(&id.pid).filter(|s| s.start == id.start) {
                self.ledger.learn(sight, kin);
            }
        }
        fn kin(&mut self, id: &Identity) -> Kin {
            let look = match (self.refused.get(&id.pid), self.sights.get(&id.pid)) {
                (Some(&errno), _) => Look::failed(&io::Error::from_raw_os_error(errno)),
                (None, Some(sight)) => Look::Seen(*sight),
                (None, None) => Look::failed(&io::Error::from_raw_os_error(3)),
            };
            self.ledger.verdict(id, &look)
        }
    }

    const SHELL: Pid = 50;
    const CLI: Pid = 101;

    impl Mac {
        /// The user's shell, the shim and its CLI, all seen while they ran.
        fn new() -> Self {
            let mut mac = Mac {
                rows: Vec::new(),
                procargs: HashMap::new(),
                sights: HashMap::new(),
                refused: HashMap::new(),
                ledger: Ledger::new(Some(7)),
            };
            mac.start(SHELL, 1, 500);
            mac.start(SHIM, SHELL, 1_000);
            mac.start(CLI, SHIM, 1_001);
            mac.ledger.stranger(&mac.sights[&SHELL]);
            mac.ledger.root(&mac.sights[&SHIM]);
            assert_eq!(mac.ledger.note(&mac.sights[&CLI]), Kin::Ours);
            mac
        }

        /// A process in its own session whose environment macOS withholds. Its version and its
        /// `unique` are its pid.
        fn start(&mut self, pid: Pid, parent: Pid, start: u64) {
            self.rows.push(proc_row(pid, parent, pid, Some(pid), UID, start, false));
            let mut withheld = 2i32.to_ne_bytes().to_vec();
            withheld.extend_from_slice(b"/bin/sleep\0\0\0\0/bin/sleep\x0060\0");
            self.procargs.insert(pid, withheld);
            let sight = Sight {
                start: StartTime(start),
                exited: false,
                unique: pid.into(),
                version: pid,
                parent_version: Some(parent),
                live_parent: (parent != 1).then_some(parent.into()),
                coalition: Some(7),
            };
            self.sights.insert(pid, sight);
        }

        /// The environment of `pid` can be read and is this.
        fn give_environment(&mut self, pid: Pid, env: &str) {
            let read = self.procargs.get_mut(&pid).unwrap();
            read.extend_from_slice(env.as_bytes());
            read.extend_from_slice(b"\0ptr_munge=\0");
        }

        /// `pid` exits; its children go to launchd.
        fn exit(&mut self, pid: Pid) {
            self.rows.retain(|r| r.pid != pid);
            self.sights.remove(&pid);
            for r in self.rows.iter_mut().filter(|r| r.ppid == pid) {
                r.ppid = 1;
                self.sights.get_mut(&r.pid).unwrap().live_parent = None;
            }
        }

        fn scan(&mut self) -> SubtreeScan {
            let (rows, procargs) = (self.rows.clone(), self.procargs.clone());
            let read = |pid: Pid| TokenRead::from_result(token_in(&procargs[&pid]));
            super::scan_macos_subtree(&rows, 0, SHIM, UID, tok(0xAA), Some(T0), read, self)
        }
    }

    fn pids(ids: &[Identity]) -> Vec<Pid> {
        ids.iter().map(|id| id.pid).collect()
    }

    #[test]
    fn a_detached_system_program_is_a_member_although_its_environment_is_withheld() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010);
        mac.exit(CLI);
        let scan = mac.scan();
        assert_eq!(pids(&scan.members), [200]);
        assert!(scan.complete);
    }

    #[test]
    fn a_double_forked_system_program_is_a_member_only_when_the_process_in_between_was_seen() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010);
        mac.start(201, 200, 1_011);
        mac.ledger.note(&mac.sights[&200]);
        mac.exit(200);
        mac.exit(CLI);
        assert_eq!(pids(&mac.scan().members), [201]);

        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010);
        mac.start(201, 200, 1_011);
        mac.exit(200);
        mac.exit(CLI);
        let scan = mac.scan();
        assert!(scan.members.is_empty(), "never signalled");
        assert_eq!(pids(&scan.unreadable), [201]);
        assert!(!scan.complete, "and never reported as an empty tree");
    }

    #[test]
    fn a_system_program_the_user_starts_meanwhile_is_neither_a_member_nor_in_the_way() {
        let mut mac = Mac::new();
        mac.start(300, SHELL, 1_020);
        mac.start(301, SHELL, 1_021);
        mac.exit(SHELL); // the terminal window is closed, its programs go on
        mac.exit(CLI);
        let scan = mac.scan();
        assert!(scan.members.is_empty(), "{scan:?}");
        assert!(scan.complete, "{scan:?}");
    }

    #[test]
    fn a_pid_that_names_another_process_by_now_is_not_claimed() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010);
        mac.exit(CLI);
        mac.rows.iter_mut().find(|r| r.pid == 200).unwrap().start = StartTime(1_009);
        let scan = mac.scan();
        assert!(scan.members.is_empty(), "{scan:?}");
        assert!(!scan.complete);
    }

    #[test]
    fn a_failed_read_and_a_withheld_environment_count_the_same() {
        let failed = TokenRead::from_result(Err(io::Error::from_raw_os_error(22)));
        let mut withheld = 1i32.to_ne_bytes().to_vec();
        withheld.extend_from_slice(b"/bin/cat\0\0/bin/cat\0");
        let withheld = TokenRead::from_result(token_in(&withheld));
        assert_eq!((failed, withheld), (TokenRead::Error, TokenRead::Error));
        for (kin, whose) in [
            (Kin::Ours, Attribution::Ours),
            (Kin::Stranger, Attribution::NotOurs),
            (Kin::Gone, Attribution::NotOurs),
            (Kin::Unknown, Attribution::Unknown),
        ] {
            assert_eq!(attribute(Some(withheld), |_| true, || kin), whose);
        }
        assert_eq!(TokenRead::from_result(Err(io::Error::from_raw_os_error(3))), TokenRead::Gone);
    }

    #[test]
    fn a_token_that_was_read_decides_and_places_the_children() {
        let mut mac = Mac::new();
        // Two orphans whose parent nobody saw: one carries the token, one that of another worker.
        for (pid, env) in [(400, tok(0xAA).env_entry()), (410, tok(0xBB).env_entry())] {
            mac.start(pid, 399, 1_030);
            mac.start(pid + 1, pid, 1_031);
            mac.give_environment(pid, &env);
        }
        mac.exit(399);
        mac.exit(CLI);
        let scan = mac.scan();
        assert_eq!(pids(&scan.members), [400, 401]);
        assert!(scan.complete, "{scan:?}");
    }

    #[test]
    fn a_descendant_without_the_token_is_a_member_and_the_users_program_is_not() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010); // cleared its environment
        mac.start(201, CLI, 1_011); // runs under a containment of its own
        mac.start(300, SHELL, 1_020);
        mac.give_environment(200, "");
        mac.give_environment(201, &tok(0xBB).env_entry());
        mac.give_environment(300, "");
        mac.exit(CLI);
        let scan = mac.scan();
        assert_eq!(pids(&scan.members), [200, 201]);
        assert!(scan.complete, "{scan:?}");
    }

    #[test]
    fn an_environment_without_a_token_does_not_make_a_process_someone_elses() {
        let mut mac = Mac::new();
        mac.start(410, 399, 1_030);
        mac.start(411, 410, 1_031);
        mac.give_environment(410, "");
        mac.exit(399);
        mac.exit(CLI);
        let scan = mac.scan();
        assert!(scan.members.is_empty(), "never signalled");
        assert_eq!(pids(&scan.unreadable), [410, 411]);
        assert!(!scan.complete);
        assert_eq!(attribute(Some(TokenRead::NoToken), |_| true, || Kin::NoRecord), Attribution::NotOurs);
        assert_eq!(attribute(Some(TokenRead::Error), |_| true, || Kin::NoRecord), Attribution::Unknown);
    }

    #[test]
    fn a_live_process_whose_numbers_cannot_be_read_keeps_the_tree_from_being_empty() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 1_010);
        mac.exit(CLI);
        mac.refused.insert(200, 22);
        let scan = mac.scan();
        assert!(scan.members.is_empty(), "{scan:?}");
        assert_eq!(pids(&scan.unreadable), [200]);
        assert!(!scan.complete, "a call that fails does not mean that the process is gone");

        mac.refused.insert(200, 3);
        assert!(mac.scan().complete, "it exited after the table was read");
    }

    #[test]
    fn a_process_whose_start_time_cannot_be_read_is_not_taken_for_an_older_one() {
        let mut mac = Mac::new();
        for (pid, parent) in [(200, CLI), (300, SHELL), (411, 399)] {
            mac.start(pid, parent, 0);
        }
        mac.exit(399);
        mac.exit(CLI);
        let scan = mac.scan();
        assert_eq!(pids(&scan.members), [200], "reported; without a start time it is never signalled");
        assert_eq!(pids(&scan.unreadable), [411], "300 is known to be the user's");
        assert!(!scan.complete);
    }

    #[test]
    fn a_cli_that_never_started_left_nothing() {
        let mut mac = Mac::new();
        mac.exit(CLI);
        mac.ledger = Ledger::new(Some(7));
        mac.start(411, 399, 1_030);
        mac.exit(399);
        assert!(!mac.scan().complete, "no root on record, for whatever reason");
        mac.ledger.never_started();
        let scan = mac.scan();
        assert!(scan.strangers.contains(&411), "{scan:?}");
        assert_eq!(scan, SubtreeScan { complete: true, strangers: scan.strangers.clone(), ..SubtreeScan::default() });
    }

    #[test]
    fn a_member_of_the_group_places_what_it_started() {
        let mut mac = Mac::new();
        mac.start(500, 499, 1_030); // its parent was never seen, but it stayed in the group
        mac.start(501, 500, 1_031);
        mac.exit(499);
        mac.exit(CLI);
        mac.rows.iter_mut().find(|r| r.pid == 500).unwrap().pgid = SHIM;
        let scan = mac.scan();
        assert_eq!(pids(&scan.members), [500, 501]);
        assert!(scan.complete, "{scan:?}");
    }

    #[test]
    fn a_descendant_running_as_another_user_keeps_the_tree_from_being_empty() {
        let mut mac = Mac::new();
        mac.start(200, CLI, 0);
        mac.start(201, SHELL, 0);
        mac.rows.iter_mut().filter(|r| r.pid >= 200).for_each(|r| r.uid = 0);
        mac.exit(CLI);
        assert_eq!(pids(&mac.scan().members), [200]);
    }
}
