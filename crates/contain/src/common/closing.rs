//! Whether somebody slipped through a reading of the process table.
//!
//! Judging everybody in a table takes a while. A member that starts another one behind the table and exits before its own
//! turn comes is gone when it is asked for, and the one that it started is not in the table: a tree of such members looks
//! empty, or as if everybody in it stood. So a reading only counts when a last look at who is there finds nobody but those
//! who were in the table and those who are proven to be somebody else's ([`nobody_slipped`]).
//!
//! Nobody is signalled for what is found here. Whoever is a member is one in the next table as well.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io;

use super::identity::{Pid, StartTime};
use super::tree::{ProcessRecord, descendants, descendants_of_any};

/// What looking at one listed pid gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row<E> {
    /// It is there.
    Runs(E),
    /// It has exited, and nobody has reaped it: it still shows whose it was (Linux).
    Zombie(E),
    /// It has exited since it was listed, or before: a list may name processes that nobody has reaped.
    Exited,
    Unreadable,
}

/// What is known of a pid that was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Was {
    /// It had exited by then.
    Gone,
    /// Judged while it was alive; it started then.
    Judged(StartTime),
    /// The same, and proven to be somebody else's: whatever it starts is so too.
    Stranger(StartTime),
}

impl Was {
    fn still(self, now: StartTime) -> bool {
        matches!(self, Was::Judged(then) | Was::Stranger(then) if then == now)
    }
}

pub type Seen = HashMap<Pid, Was>;

/// What came of the last look at who is there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Closing {
    /// Nobody slipped through.
    Closed,
    /// Somebody is there who was not in the table, and nothing proves that he is somebody else's.
    Slipped,
    /// Somebody exited during every look who may have been a member.
    Restless,
    /// The list or a row could not be read.
    Unreadable,
    /// The time was up before a look that would have been needed; or nobody asked, since the reading did not count anyway.
    #[default]
    NotLooked,
}

/// How often the last look is taken again because somebody exited during it who may have been a member.
const LOOKS: usize = 5;

/// Whether everybody who is there now is in `seen` or a proven stranger.
///
/// `true` stands for one moment, that of the last `list`: whoever ran then either ran when he was `seen` too, so that he
/// was judged while he was alive, or is a stranger. Whoever had exited had done so before that moment, and what he had
/// started was there. That is why a look during which somebody exited does not count: he may have started somebody after
/// the list was made. The exit of a stranger changes nothing, since nobody whom he started is a member; on a busy machine
/// somebody exits during every look. (That it was the stranger, and not another one with his pid, is not asked: all pids
/// would have to be used up between the two.)
///
/// A look takes as long as reading the table, so `again` is asked before each of them; `false`: the time is up.
pub fn nobody_slipped<E>(
    mut seen: Seen,
    mut list: impl FnMut() -> io::Result<Vec<Pid>>,
    mut row: impl FnMut(Pid) -> Row<E>,
    start: impl Fn(&E) -> StartTime,
    mut stranger: impl FnMut(&E) -> bool,
    mut again: impl FnMut() -> bool,
) -> Closing {
    for _ in 0..LOOKS {
        if !again() {
            return Closing::NotLooked;
        }
        let Ok(mut pids) = list() else { return Closing::Unreadable };
        // Whoever is new first, and the youngest before the others: many a process lives for a moment only, and shows
        // whose it is only while it is there.
        pids.sort_unstable_by_key(|&pid| (seen.contains_key(&pid), Reverse(pid)));
        let mut exited = false;
        let mut new: Vec<(Pid, E)> = Vec::new();
        for pid in pids {
            let was = seen.get(&pid).copied();
            match row(pid) {
                Row::Unreadable => return Closing::Unreadable,
                Row::Runs(entry) if was.is_some_and(|w| w.still(start(&entry))) => {}
                Row::Runs(entry) if stranger(&entry) => {
                    seen.insert(pid, Was::Stranger(start(&entry)));
                }
                Row::Runs(entry) => new.push((pid, entry)),
                gone => {
                    let harmless = matches!(was, Some(Was::Gone | Was::Stranger(_))) || matches!(&gone, Row::Zombie(e) if stranger(e));
                    exited |= !harmless;
                    seen.insert(pid, Was::Gone);
                }
            }
        }
        // The list is in no useful order: whose a child is may only be known once its parent is.
        while !new.is_empty() {
            let before = new.len();
            new.retain(|(pid, entry)| {
                let proven = stranger(entry);
                if proven {
                    seen.insert(*pid, Was::Stranger(start(entry)));
                }
                !proven
            });
            if new.len() == before {
                break;
            }
        }
        // Whoever is still there without any proof is one who slipped through. One who exited before he was placed is not.
        for (pid, entry) in new {
            match row(pid) {
                Row::Runs(now) if start(&now) == start(&entry) => return Closing::Slipped,
                Row::Unreadable => return Closing::Unreadable,
                _ => {
                    seen.insert(pid, Was::Gone);
                    exited = true;
                }
            }
        }
        if !exited {
            return Closing::Closed;
        }
    }
    Closing::Restless
}

/// Whose a process is by its parents alone (Linux): every living descendant of a subreaper has it above him, whoever
/// exited in between. The other way round, nobody who is not below it ever gets there.
#[derive(Debug)]
pub struct Parents {
    /// Whether each is the root or below it.
    below: HashMap<Pid, bool>,
    /// The table lacks even the first process: this system hides what other users run (`hidepid`).
    hidden: bool,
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
        Self { below, hidden: !records.iter().any(|r| r.pid == 1) }
    }

    /// Whether `pid` is below the root, if the table places it.
    pub fn below(&self, pid: Pid) -> Option<bool> {
        self.below.get(&pid).copied()
    }

    /// Whether `pid`, whose parent was `parent` a moment ago, is proven not to be below the root. `parent_of` reads the
    /// parent that a process has now, also of one that has exited and is not reaped yet; `Ok(None)`: it is not there, or not
    /// shown. What cannot be read proves nothing.
    pub fn stranger(&mut self, pid: Pid, parent: Pid, parent_of: impl Fn(Pid) -> io::Result<Option<Pid>>) -> bool {
        let (mut child, mut up) = (pid, parent);
        for _ in 0..64 {
            if let Some(below) = self.below.get(&up).copied().or((up == 0).then_some(false)) {
                self.below.insert(pid, below);
                return !below;
            }
            match parent_of(up) {
                Err(_) => return false,
                Ok(Some(next)) => (child, up) = (up, next),
                Ok(None) => match parent_of(child) {
                    // It is there and is not shown. Where not even the first process is (`hidepid`) that is true of
                    // everything another user runs, and nobody ever saw who is below that. The table says so, which was
                    // read as a whole; asking for the first process again could fail for any reason.
                    Ok(Some(same)) if same == up => return self.hidden,
                    Ok(Some(now)) => up = now,
                    Ok(None) | Err(_) => return false,
                },
            }
        }
        false
    }
}

#[cfg(test)]
#[path = "closing_tests.rs"]
mod tests;
