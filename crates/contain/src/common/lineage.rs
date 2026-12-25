//! Who descends from a containment's root, by the numbers the macOS kernel gives every process
//! (CT1; the reader is `crate::macos::lineage`). Pure bookkeeping without system calls, so every
//! platform tests it.
//!
//! The containment token is the usual evidence that a process that left the session is ours. With
//! System Integrity Protection on, macOS leaves the environment of its own programs (`/bin/sleep`,
//! `/bin/sh`, ...) out of what it reports, so for them the token says nothing either way. The
//! second piece of evidence is descent, and it only counts when it is exact:
//!
//! - `unique`: the kernel numbers every process once and never reuses a number, not even when the
//!   pid is reused; it stays the same across `exec`.
//! - `version`: a number a process gets when it is created and again at every `exec`. A process also
//!   carries the version its **original** parent had when it was forked, and that never changes, not
//!   when the parent dies and not when the process is handed to launchd or runs another program.
//!   macOS reports it since some 15.x release (missing in xnu-11215, there in xnu-11417).
//! - the current parent, as long as it is neither launchd (which adopts orphans) nor a debugger
//!   (which adopts the process it is attached to).
//! - the resource coalition: inherited over `fork` and `exec`, and only launchd's own privileged
//!   helpers can start a process in another one. A process in another coalition is not a descendant.
//!
//! [`Ledger`] keeps a verdict for every process seen while it was alive: [`Kin::Ours`] or
//! [`Kin::Stranger`]. A process gets its verdict from its parent's, so an orphan can be placed as
//! long as its parent was seen at any time. A process whose parent was never seen stays
//! [`Kin::Unknown`]: it is never signalled and keeps the tree unconfirmed.
//!
//! Every answer other than "unknown" needs evidence, the negative ones too: a process is gone only
//! when the system says that there is no such process ([`Look::failed`]), and nobody is a stranger
//! while the root itself is not on record.

use std::collections::{HashMap, HashSet};
use std::io;

use super::identity::{Identity, StartTime};

/// What descent says about a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kin {
    /// It descends from the root.
    Ours,
    /// It does not descend from the root.
    Stranger,
    /// No evidence either way.
    Unknown,
    /// It has exited.
    Gone,
    /// Nobody keeps a record of descent here ([`NoKinship`]): the environment decides alone.
    NoRecord,
}

/// Where a scan asks for descent.
pub trait Kinship {
    /// Other evidence (group, session, token) settled who `id` is; its children follow it. Does not
    /// replace a verdict descent already gave.
    fn learn(&mut self, id: &Identity, kin: Kin);
    /// The verdict for exactly this process (pid and start time).
    fn kin(&mut self, id: &Identity) -> Kin;
}

/// No record of descent (Linux, where the subreaper keeps descendants in the subtree).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoKinship;

impl Kinship for NoKinship {
    fn learn(&mut self, _: &Identity, _: Kin) {}
    fn kin(&mut self, _: &Identity) -> Kin {
        Kin::NoRecord
    }
}

/// One process as the system reports it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sight {
    /// `StartTime(0)` when it cannot be read (another user's process).
    pub start: StartTime,
    /// It has exited and only waits to be reaped.
    pub exited: bool,
    pub unique: u64,
    pub version: u32,
    /// The version of the parent that forked it; `None` when this macOS does not report it.
    pub parent_version: Option<u32>,
    /// `unique` of the current parent; `None` when that is launchd or a debugger, or unreadable.
    pub live_parent: Option<u64>,
    pub coalition: Option<u64>,
}

/// What looking at a pid gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Seen(Sight),
    /// The system says that there is no such process, or the pid passed on while looking.
    Gone,
    /// The numbers could not be read. The process may well be alive.
    Unreadable,
}

impl Look {
    /// What a failed call says: only `ESRCH` means that the process is gone.
    pub fn failed(e: &io::Error) -> Self {
        /// `ESRCH`, the same on Linux and macOS.
        const NO_SUCH_PROCESS: i32 = 3;
        if e.raw_os_error() == Some(NO_SUCH_PROCESS) { Look::Gone } else { Look::Unreadable }
    }

    pub fn seen(self) -> Option<Sight> {
        match self {
            Look::Seen(sight) => Some(sight),
            Look::Gone | Look::Unreadable => None,
        }
    }
}

#[derive(Debug)]
struct Entry {
    kin: Kin,
    versions: Vec<u32>,
    /// Whole process lists in a row this process was missing from.
    missing: u8,
}

/// What is known about the root of the containment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Root {
    /// Not on record (yet, or it could not be read): its descendants look like its parent's.
    #[default]
    Unrecorded,
    Recorded,
    /// It never ran, so nobody descends from it.
    NeverStarted,
}

/// One pass over the whole process list.
#[derive(Debug, Default)]
pub struct Pass {
    seen: HashSet<u64>,
    unread: bool,
}

impl Pass {
    pub fn saw(&mut self, unique: u64) {
        self.seen.insert(unique);
    }

    /// A listed process could not be read. Unless it is gone, somebody of this list is not in `seen`.
    pub fn failed(&mut self, e: &io::Error) {
        self.unread |= Look::failed(e) != Look::Gone;
    }
}

/// Runs a system call that returns the number of bytes written, and says whether it filled all of
/// `size`. Such calls (libproc) set `errno` only when they fail: an older `ESRCH` left there must not
/// make a live process look gone, so `errno` is cleared first, and an answer of another length is
/// an error without a system error number.
pub fn answered(size: i32, clear_errno: impl FnOnce(), call: impl FnOnce() -> i32, errno: impl FnOnce() -> i32) -> io::Result<()> {
    clear_errno();
    let got = call();
    match errno() {
        _ if got == size => Ok(()),
        e if got <= 0 && e != 0 => Err(io::Error::from_raw_os_error(e)),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "an answer of an unexpected length")),
    }
}

/// The verdicts, by `unique`.
#[derive(Debug, Default)]
pub struct Ledger {
    entries: HashMap<u64, Entry>,
    /// Which process had a version, at any time.
    versions: HashMap<u32, u64>,
    /// The coalition of the root.
    coalition: Option<u64>,
    root: Root,
    /// The version of the first process noted, see [`Ledger::check_wrap`].
    first_version: Option<u32>,
    /// Versions may repeat from here on, so they prove nothing any more.
    versions_used_up: bool,
}

impl Ledger {
    /// An empty ledger for a root in `coalition` (the root inherits it from whoever starts it).
    pub fn new(coalition: Option<u64>) -> Self {
        Self { coalition: coalition.filter(|&c| c != 0), ..Self::default() }
    }

    /// Records a process that was there before the root was started: it cannot descend from it.
    pub fn stranger(&mut self, sight: &Sight) {
        self.put(sight, Kin::Stranger);
    }

    /// Records the root itself.
    pub fn root(&mut self, sight: &Sight) {
        self.entries.remove(&sight.unique);
        self.put(sight, Kin::Ours);
        self.root = Root::Recorded;
    }

    /// The root could not be started. Only for a caller that knows this for a fact.
    pub fn never_started(&mut self) {
        self.root = Root::NeverStarted;
    }

    /// A process already in the ledger was seen again, perhaps after an `exec`. `None` when it is
    /// not in the ledger.
    pub fn refresh(&mut self, unique: u64, version: u32) -> Option<Kin> {
        let entry = self.entries.get_mut(&unique)?;
        entry.missing = 0;
        let kin = entry.kin;
        if !entry.versions.contains(&version) {
            entry.versions.push(version);
            self.add_version(version, unique);
        }
        Some(kin)
    }

    /// The verdict for a process; a new one other than [`Kin::Unknown`] is kept.
    pub fn note(&mut self, sight: &Sight) -> Kin {
        if let Some(kin) = self.refresh(sight.unique, sight.version) {
            return kin;
        }
        let kin = self.judge(sight);
        if kin != Kin::Unknown {
            self.put(sight, kin);
        }
        kin
    }

    /// Keeps a verdict that came from other evidence, unless there already is one. Without a start
    /// time nothing shows that `sight` is still the process the evidence was about.
    pub fn learn(&mut self, sight: &Sight, kin: Kin) {
        if sight.start == StartTime(0) {
            return;
        }
        if self.note(sight) == Kin::Unknown && matches!(kin, Kin::Ours | Kin::Stranger) {
            self.put(sight, kin);
        }
    }

    /// The verdict for the process a table listed as `listed`, of which `look` is what its pid names
    /// now. Another start time means the pid was reused: nothing is known about the listed process.
    pub fn verdict(&mut self, listed: &Identity, look: &Look) -> Kin {
        match look {
            Look::Gone => Kin::Gone,
            _ if self.root == Root::NeverStarted => Kin::Stranger,
            Look::Unreadable => Kin::Unknown,
            Look::Seen(s) if s.exited => Kin::Gone,
            Look::Seen(s) if s.start != listed.start => Kin::Unknown,
            Look::Seen(_) if self.root == Root::Unrecorded => Kin::Unknown,
            Look::Seen(s) => self.note(s),
        }
    }

    /// Whether a process is in the root's coalition, as far as that can be told.
    pub fn same_coalition(&self, sight: &Sight) -> bool {
        !matches!((self.coalition, sight.coalition), (Some(ours), Some(theirs)) if ours != theirs)
    }

    /// Ends one pass over the whole process list. A process missing from two lists in a row is
    /// forgotten: all its children existed before the second list was made and got their own verdict
    /// from that one. One that could not be read is not missing, so an incomplete pass forgets
    /// nobody.
    pub fn end_pass(&mut self, pass: &Pass) {
        if pass.unread {
            return;
        }
        let versions = &mut self.versions;
        self.entries.retain(|unique, entry| {
            if pass.seen.contains(unique) {
                entry.missing = 0;
                return true;
            }
            entry.missing += 1;
            if entry.missing < 2 {
                return true;
            }
            for version in &entry.versions {
                versions.remove(version);
            }
            false
        });
    }

    fn judge(&self, sight: &Sight) -> Kin {
        if !self.same_coalition(sight) {
            return Kin::Stranger;
        }
        let of_parent = |unique: &u64| self.entries.get(unique).map(|e| e.kin);
        if let Some(kin) = sight.live_parent.as_ref().and_then(of_parent) {
            return kin;
        }
        if self.versions_used_up {
            return Kin::Unknown;
        }
        sight.parent_version.and_then(|v| self.versions.get(&v)).and_then(of_parent).unwrap_or(Kin::Unknown)
    }

    fn put(&mut self, sight: &Sight, kin: Kin) {
        self.entries.insert(sight.unique, Entry { kin, versions: vec![sight.version], missing: 0 });
        self.add_version(sight.version, sight.unique);
    }

    fn add_version(&mut self, version: u32, unique: u64) {
        self.check_wrap(version);
        if self.versions.insert(version, unique).is_some_and(|other| other != unique) {
            self.versions_used_up = true;
        }
    }

    /// Versions are 32 bits wide and handed out in order, so after 2^32 forks and execs they
    /// repeat. Long before that (from 2^31 to 2^31 + 2^30 after the first one noted) this stops
    /// using them. Smaller numbers than the first are older processes, noted late.
    fn check_wrap(&mut self, version: u32) {
        let first = *self.first_version.get_or_insert(version);
        let ahead = version.wrapping_sub(first);
        if (1 << 31..(1 << 31) + (1 << 30)).contains(&ahead) {
            self.versions_used_up = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: u64 = 70;

    /// A process forked by one that had `parent_version` and handed to launchd since.
    fn orphan(unique: u64, version: u32, parent_version: u32) -> Sight {
        Sight {
            start: StartTime(unique),
            exited: false,
            unique,
            version,
            parent_version: Some(parent_version),
            live_parent: None,
            coalition: Some(APP),
        }
    }

    fn child(unique: u64, version: u32, parent: &Sight) -> Sight {
        Sight { live_parent: Some(parent.unique), ..orphan(unique, version, parent.version) }
    }

    /// launchd, the user's shell (both there before the root) and the root.
    fn ledger() -> (Ledger, Sight, Sight) {
        let mut ledger = Ledger::new(Some(APP));
        ledger.stranger(&Sight { coalition: Some(1), ..orphan(1, 2, 0) });
        let shell = orphan(50, 500, 2);
        ledger.stranger(&shell);
        let root = child(100, 1000, &shell);
        ledger.root(&root);
        (ledger, shell, root)
    }

    fn pass(seen: &[u64]) -> Pass {
        let mut pass = Pass::default();
        seen.iter().for_each(|&unique| pass.saw(unique));
        pass
    }

    #[test]
    fn an_orphan_is_ours_when_its_parent_was_seen() {
        let (mut ledger, _, root) = ledger();
        let cli = child(101, 1002, &root);
        assert_eq!(ledger.note(&cli), Kin::Ours);
        // The CLI exits; what it left has launchd as its parent and has run another program.
        assert_eq!(ledger.note(&orphan(102, 1010, cli.version)), Kin::Ours);
    }

    #[test]
    fn an_orphan_stays_ours_after_its_parent_is_forgotten() {
        let (mut ledger, _, root) = ledger();
        let cli = child(101, 1002, &root);
        ledger.note(&cli);
        let left = orphan(102, 1010, cli.version);
        // First list without the CLI: it is kept, because this list may be older than the orphan.
        ledger.end_pass(&pass(&[1, 50, 100]));
        assert_eq!(ledger.note(&left), Kin::Ours);
        ledger.end_pass(&pass(&[1, 50, 100, 102]));
        assert_eq!(ledger.refresh(101, 1002), None, "forgotten after the second list");
        assert_eq!(ledger.note(&left), Kin::Ours);
        assert_eq!(ledger.note(&orphan(103, 1020, left.version)), Kin::Ours, "and so are its children");
    }

    #[test]
    fn an_orphan_whose_parent_was_never_seen_is_unknown() {
        let (mut ledger, ..) = ledger();
        let left = orphan(103, 1011, 1005);
        assert_eq!(ledger.note(&left), Kin::Unknown);
        assert_eq!(ledger.note(&child(104, 1012, &left)), Kin::Unknown, "and so is what it starts");
    }

    #[test]
    fn a_program_the_user_starts_is_a_stranger_also_after_its_shell_is_gone() {
        let (mut ledger, shell, _) = ledger();
        assert_eq!(ledger.note(&child(110, 1100, &shell)), Kin::Stranger);
        assert_eq!(ledger.note(&orphan(111, 1101, shell.version)), Kin::Stranger);
        assert_eq!(ledger.note(&orphan(112, 1102, 2)), Kin::Stranger, "started by launchd itself");
    }

    #[test]
    fn a_process_in_another_coalition_is_a_stranger_whatever_else_it_shows() {
        let (mut ledger, _, root) = ledger();
        assert_eq!(ledger.note(&Sight { coalition: Some(71), ..orphan(120, 1200, 1005) }), Kin::Stranger);
        assert_eq!(ledger.note(&Sight { coalition: Some(71), ..child(121, 1201, &root) }), Kin::Stranger);
        assert_eq!(ledger.note(&Sight { coalition: None, ..orphan(122, 1202, 1005) }), Kin::Unknown, "not readable proves nothing");
    }

    #[test]
    fn a_version_from_before_and_after_an_exec_both_name_the_parent() {
        let (mut ledger, _, root) = ledger();
        let sh = child(101, 1001, &root);
        ledger.note(&sh);
        ledger.note(&Sight { version: 1003, ..sh });
        assert_eq!(ledger.note(&orphan(102, 1010, 1001)), Kin::Ours);
        assert_eq!(ledger.note(&orphan(103, 1011, 1003)), Kin::Ours);
    }

    #[test]
    fn without_the_parents_version_only_a_live_parent_counts() {
        let (mut ledger, shell, root) = ledger();
        let seen = Sight { parent_version: None, ..child(101, 1002, &root) };
        assert_eq!(ledger.note(&seen), Kin::Ours);
        assert_eq!(ledger.note(&Sight { live_parent: None, ..seen }), Kin::Ours, "seen in time, an orphan now");
        assert_eq!(ledger.note(&Sight { parent_version: None, ..orphan(102, 1010, 0) }), Kin::Unknown, "seen too late");
        assert_eq!(ledger.note(&Sight { parent_version: None, ..child(103, 1011, &shell) }), Kin::Stranger);
    }

    #[test]
    fn a_reused_pid_is_not_the_listed_process() {
        let (mut ledger, _, root) = ledger();
        let ours = child(101, 1002, &root);
        let listed = Identity::new(4242, ours.start);
        assert_eq!(ledger.verdict(&listed, &Look::Seen(ours)), Kin::Ours);
        let earlier = Identity::new(4242, StartTime(ours.start.0 - 1));
        assert_eq!(ledger.verdict(&earlier, &Look::Seen(ours)), Kin::Unknown, "the pid names another process now");
        assert_eq!(ledger.verdict(&listed, &Look::Seen(Sight { exited: true, ..ours })), Kin::Gone);
        assert_eq!(ledger.verdict(&listed, &Look::Gone), Kin::Gone);
    }

    #[test]
    fn only_no_such_process_means_gone() {
        let (mut ledger, _, root) = ledger();
        let ours = child(101, 1002, &root);
        ledger.note(&ours);
        let listed = Identity::new(4242, ours.start);
        assert_eq!(ledger.verdict(&listed, &Look::failed(&io::Error::from_raw_os_error(3))), Kin::Gone);
        // EPERM, ENOMEM (the structure grew), EINVAL (no such call any more), and no errno at all.
        for e in [1, 12, 22].map(io::Error::from_raw_os_error).into_iter().chain([io::Error::from(io::ErrorKind::InvalidData)]) {
            assert_eq!(ledger.verdict(&listed, &Look::failed(&e)), Kin::Unknown, "{e}");
        }
    }

    #[test]
    fn a_process_that_could_not_be_read_is_not_missing_from_a_pass() {
        let (mut ledger, _, root) = ledger();
        let cli = child(101, 1002, &root);
        ledger.note(&cli);
        for _ in 0..3 {
            let mut unread = pass(&[1, 50, 100]);
            unread.failed(&io::Error::from_raw_os_error(22));
            ledger.end_pass(&unread);
        }
        assert_eq!(ledger.note(&orphan(102, 1010, cli.version)), Kin::Ours, "the CLI was not forgotten");
        for _ in 0..2 {
            let mut gone = pass(&[1, 50, 100, 102]);
            gone.failed(&io::Error::from_raw_os_error(3));
            ledger.end_pass(&gone);
        }
        assert_eq!(ledger.refresh(101, 1002), None, "one that exited is");
    }

    #[test]
    fn only_the_calls_own_error_counts() {
        use std::cell::Cell;
        // `ESRCH` is what an earlier call left behind.
        let ask = |got: i32, fails_with: Option<i32>| {
            let errno = Cell::new(3);
            let call = || {
                fails_with.into_iter().for_each(|e| errno.set(e));
                got
            };
            answered(56, || errno.set(0), call, || errno.get())
        };
        ask(56, None).unwrap();
        assert_eq!(Look::failed(&ask(0, Some(3)).unwrap_err()), Look::Gone);
        assert_eq!(Look::failed(&ask(0, Some(12)).unwrap_err()), Look::Unreadable);
        assert_eq!(Look::failed(&ask(0, None).unwrap_err()), Look::Unreadable, "nothing written, and no error either");
        assert_eq!(Look::failed(&ask(48, None).unwrap_err()), Look::Unreadable, "a shorter structure");
    }

    #[test]
    fn nobody_descends_from_a_root_that_never_ran() {
        let mut ledger = Ledger::new(Some(APP));
        let users = orphan(120, 1200, 1005);
        let listed = Identity::new(4242, users.start);
        assert_eq!(ledger.verdict(&listed, &Look::Seen(users)), Kin::Unknown);
        ledger.never_started();
        assert_eq!(ledger.verdict(&listed, &Look::Seen(users)), Kin::Stranger);
        assert_eq!(ledger.verdict(&listed, &Look::Unreadable), Kin::Stranger);
    }

    #[test]
    fn evidence_about_a_process_without_a_start_time_is_not_kept() {
        let (mut ledger, ..) = ledger();
        let left = Sight { start: StartTime(0), ..orphan(103, 1011, 1005) };
        ledger.learn(&left, Kin::Ours);
        assert_eq!(ledger.note(&orphan(104, 1012, left.version)), Kin::Unknown, "the pid may have passed on");
    }

    #[test]
    fn nobody_is_a_stranger_before_the_root_is_on_record() {
        let mut ledger = Ledger::new(Some(APP));
        let shell = orphan(50, 500, 2);
        ledger.stranger(&shell);
        let cli = child(100, 1000, &shell);
        let listed = Identity::new(4242, cli.start);
        assert_eq!(ledger.verdict(&listed, &Look::Seen(cli)), Kin::Unknown, "it may be the root");
        ledger.root(&cli);
        assert_eq!(ledger.verdict(&listed, &Look::Seen(cli)), Kin::Ours);
    }

    #[test]
    fn a_version_two_processes_had_names_nobody() {
        let (mut ledger, shell, root) = ledger();
        let cli = child(101, 1002, &root);
        ledger.note(&cli);
        assert_eq!(ledger.note(&orphan(102, 1003, cli.version)), Kin::Ours);
        // The user's program shows the version the CLI had: its orphans must not become ours, nor
        // the CLI's orphans strangers.
        ledger.note(&Sight { version: cli.version, ..child(110, 0, &shell) });
        assert_eq!(ledger.note(&orphan(111, 1101, cli.version)), Kin::Unknown);
        assert_eq!(ledger.note(&child(103, 1102, &cli)), Kin::Ours, "a live parent still counts");
    }

    #[test]
    fn other_evidence_places_a_process_and_its_children_but_does_not_overrule_descent() {
        let (mut ledger, shell, _) = ledger();
        let left = orphan(103, 1011, 1005);
        ledger.learn(&left, Kin::Unknown);
        assert_eq!(ledger.note(&left), Kin::Unknown);
        ledger.learn(&left, Kin::Ours); // it carried the token
        assert_eq!(ledger.note(&orphan(104, 1012, left.version)), Kin::Ours);
        let users = child(110, 1100, &shell);
        ledger.learn(&users, Kin::Ours);
        assert_eq!(ledger.note(&users), Kin::Stranger);
    }

    #[test]
    fn versions_are_given_up_long_before_they_repeat() {
        let (mut ledger, _, root) = ledger();
        let cli = child(101, 1002, &root);
        ledger.note(&cli);
        assert_eq!(ledger.note(&orphan(102, u32::MAX, cli.version)), Kin::Ours, "a process older than the first one noted");
        ledger.note(&child(103, 1002 + (1 << 31), &root));
        assert_eq!(ledger.note(&orphan(104, 1010, cli.version)), Kin::Unknown);
        assert_eq!(ledger.note(&child(105, 1011, &cli)), Kin::Ours, "a live parent still counts");
    }
}
