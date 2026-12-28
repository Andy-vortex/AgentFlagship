//! Whether somebody slipped through a reading of the process table.
//!
//! Judging everybody in a table takes a while. A member that starts another one behind the table and exits before its own
//! turn comes is gone when it is asked for, and the one that it started is not in the table: a tree of such members looks
//! empty, or as if everybody in it stood. So a reading only counts when a last look at who is there finds nobody but those
//! who were in the table and those who are proven to be somebody else's ([`nobody_slipped`]).
//!
//! Nobody is signalled for what is found here. Whoever is a member is one in the next table as well.

use std::collections::{HashMap, HashSet};
use std::io;

use super::identity::{Pid, StartTime};
use super::tree::{ProcessRecord, descendants, descendants_of_any};

/// What looking at one listed pid gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row<E> {
    /// It is there.
    Runs(E),
    /// It has exited since it was listed, or before: a list may name processes that nobody has reaped.
    Exited,
    Unreadable,
}

/// Who was looked at: when it started, `None` when it had exited by then.
pub type Seen = HashMap<Pid, Option<StartTime>>;

/// How often the last look is taken again because somebody exited during it.
const LOOKS: usize = 5;

/// Whether everybody who is there now is in `seen` or a proven stranger.
///
/// `true` stands for one moment, that of the last `list`: whoever ran then either ran when he was `seen` too, so that he
/// was judged while he was alive, or is a stranger. Whoever had exited had done so before that moment, and what he had
/// started was there. That is why a look during which somebody exited does not count: he may have started somebody after
/// the list was made.
pub fn nobody_slipped<E>(
    mut seen: Seen,
    mut list: impl FnMut() -> io::Result<Vec<Pid>>,
    mut row: impl FnMut(Pid) -> Row<E>,
    start: impl Fn(&E) -> StartTime,
    mut stranger: impl FnMut(&E) -> bool,
) -> bool {
    for _ in 0..LOOKS {
        let Ok(pids) = list() else { return false };
        let mut exited = false;
        let mut new: Vec<(Pid, E)> = Vec::new();
        for pid in pids {
            match row(pid) {
                Row::Unreadable => return false,
                Row::Exited => exited |= seen.insert(pid, None) != Some(None),
                Row::Runs(entry) if seen.get(&pid) == Some(&Some(start(&entry))) => {}
                Row::Runs(entry) => new.push((pid, entry)),
            }
        }
        // The list is in no useful order: whose a child is may only be known once its parent is.
        while !new.is_empty() {
            let before = new.len();
            new.retain(|(pid, entry)| {
                let proven = stranger(entry);
                if proven {
                    seen.insert(*pid, Some(start(entry)));
                }
                !proven
            });
            if new.len() == before {
                return false;
            }
        }
        if !exited {
            return true;
        }
    }
    false
}

/// Whose a process is by its parents alone (Linux): every living descendant of a subreaper has it above him, whoever
/// exited in between. The other way round, nobody who is not below it ever gets there.
#[derive(Debug)]
pub struct Parents {
    /// Whether each is the root or below it.
    below: HashMap<Pid, bool>,
}

impl Parents {
    /// Who can be placed by the table alone. Whoever has a parent that is not in it cannot: the row of the parent was
    /// read after he had exited, so the links of the table are not those of one moment.
    pub fn new(root: Pid, records: &[ProcessRecord]) -> Self {
        // Whoever has no parent at all: the first process, and what comes from outside of the container.
        let first: Vec<Pid> = records.iter().filter(|r| r.ppid == 0).map(|r| r.pid).collect();
        let ours: HashSet<Pid> = descendants(root, records).iter().map(|r| r.pid).chain([root]).collect();
        let all = first.iter().copied().chain(descendants_of_any(&first, records).into_iter().map(|r| r.pid));
        let below = all.chain(ours.iter().copied()).map(|pid| (pid, ours.contains(&pid))).collect();
        Self { below }
    }

    pub fn placed(&self, pid: Pid) -> bool {
        self.below.contains_key(&pid)
    }

    /// Whether `pid`, whose parent was `parent` a moment ago, is proven not to be below the root. `parent_of` reads the
    /// parent that a process has now, also of one that has exited and is not reaped yet.
    pub fn stranger(&mut self, pid: Pid, parent: Pid, parent_of: impl Fn(Pid) -> Option<Pid>) -> bool {
        let (mut child, mut up) = (pid, parent);
        for _ in 0..64 {
            if let Some(below) = self.below.get(&up).copied().or((up == 0).then_some(false)) {
                self.below.insert(pid, below);
                return !below;
            }
            match parent_of(up) {
                Some(next) => (child, up) = (up, next),
                None => match parent_of(child) {
                    // It is there and is not shown. Where not even the first process is (`hidepid`) that is true of
                    // everything another user runs, and nobody ever saw who is below that.
                    Some(same) if same == up => return parent_of(1).is_none(),
                    Some(now) => up = now,
                    None => return false,
                },
            }
        }
        false
    }
}

#[cfg(test)]
#[path = "closing_tests.rs"]
mod tests;
