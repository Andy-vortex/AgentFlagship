//! Descendants of a root in a process snapshot (Linux shim subtree 2.2, macOS live-leader subtree
//! 2.3, Windows degraded snapshot tree 2.1).

use std::collections::{HashMap, HashSet};

use super::identity::{Pid, StartTime};

/// One row of a process snapshot: pid, parent pid, and the start time when known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: Pid,
    pub ppid: Pid,
    pub start: Option<StartTime>,
}

/// Every record that descends from `root` through parent links, in breadth-first order; `root`
/// itself is not included.
///
/// A parent link only counts when the child did not start before the parent (both start times
/// known). On Windows a parent pid may have been reused by an unrelated, later process, and this
/// rule keeps that process's "children" out (2.1); on POSIX parent links are always current and the
/// rule never removes anything. Records repeating a pid keep the first.
pub fn descendants(root: Pid, records: &[ProcessRecord]) -> Vec<ProcessRecord> {
    let mut by_pid: HashMap<Pid, ProcessRecord> = HashMap::new();
    for r in records {
        by_pid.entry(r.pid).or_insert(*r);
    }
    let mut children: HashMap<Pid, Vec<ProcessRecord>> = HashMap::new();
    for r in by_pid.values() {
        if r.pid != r.ppid {
            children.entry(r.ppid).or_default().push(*r);
        }
    }
    for list in children.values_mut() {
        list.sort_by_key(|r| r.pid);
    }
    let mut out = Vec::new();
    let mut seen: HashSet<Pid> = HashSet::from([root]);
    let mut queue = vec![(root, by_pid.get(&root).and_then(|r| r.start))];
    while !queue.is_empty() {
        let mut next = Vec::new();
        for (parent, parent_start) in queue {
            for child in children.get(&parent).into_iter().flatten() {
                let ordered = match (parent_start, child.start) {
                    (Some(p), Some(c)) => c >= p,
                    _ => true,
                };
                if ordered && seen.insert(child.pid) {
                    out.push(*child);
                    next.push((child.pid, child.start));
                }
            }
        }
        queue = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pid: Pid, ppid: Pid, start: u64) -> ProcessRecord {
        ProcessRecord { pid, ppid, start: Some(StartTime(start)) }
    }

    #[test]
    fn descendants_follow_parent_links_only() {
        let table = [rec(1, 0, 0), rec(10, 1, 5), rec(11, 10, 6), rec(12, 11, 7), rec(20, 1, 5), rec(21, 20, 8)];
        let pids: Vec<Pid> = descendants(10, &table).iter().map(|r| r.pid).collect();
        assert_eq!(pids, [11, 12]);
        assert!(descendants(12, &table).is_empty());
    }

    #[test]
    fn a_child_older_than_its_parent_is_not_a_descendant() {
        // pid 30 was reused by a process started at 50; 31 claims it as parent but started at 9.
        let table = [rec(30, 1, 50), rec(31, 30, 9), rec(32, 30, 60)];
        let pids: Vec<Pid> = descendants(30, &table).iter().map(|r| r.pid).collect();
        assert_eq!(pids, [32]);
    }

    #[test]
    fn unknown_start_times_and_cycles_are_tolerated() {
        let table = [
            ProcessRecord { pid: 5, ppid: 6, start: None },
            ProcessRecord { pid: 6, ppid: 5, start: None },
            ProcessRecord { pid: 7, ppid: 7, start: None },
        ];
        let pids: Vec<Pid> = descendants(5, &table).iter().map(|r| r.pid).collect();
        assert_eq!(pids, [6]);
    }
}
