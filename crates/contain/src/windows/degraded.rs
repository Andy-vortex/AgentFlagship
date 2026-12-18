//! The degraded mode of design 2.1: when a process could not be put into a Job, its tree is found
//! through a Toolhelp process snapshot (parent ids) and ended process by process.
//!
//! Every node is opened (pinned) before anything is done to it, and its creation time decides
//! whether it counts: a child must have been created no earlier than the root and no earlier than
//! the parent it was reached through ([`crate::common::descendants`]). A parent id in the snapshot
//! may name an exited process whose id was reused; the reusing process is younger than the real
//! children, so this rule drops them. A node that cannot be opened is left out together with its
//! subtree, because its age is unknown. The caller logs a warning and reports
//! [`crate::common::Containment::Degraded`].
//!
//! What this cannot reach: descendants whose parent exited before the snapshot (the chain is
//! broken), and processes started through other services.

use std::collections::HashMap;
use std::io;

use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;

use super::process::Process;
use super::toolhelp;
use crate::common::{Pid, ProcessRecord, descendants};

/// What happened to one process of the tree.
#[derive(Debug)]
pub struct TreeKill {
    pub pid: Pid,
    pub exe: String,
    /// `Ok` once `TerminateProcess` was accepted, or the process had already exited (it may take a
    /// moment to go away).
    pub result: io::Result<()>,
}

/// Ends `root` and every descendant the snapshot can still connect to it. All accepted nodes are
/// opened (pinned) first; then they are ended parents first, so a parent cannot start new children
/// after its listed children are gone. `root` is pinned by the caller's [`Process`]. Returns one
/// entry per process acted on, root first.
pub fn kill_tree(root: &Process) -> io::Result<Vec<TreeKill>> {
    let table = toolhelp::processes()?;
    let exe: HashMap<Pid, String> = table.iter().map(|e| (e.pid, e.exe.clone())).collect();
    let links: Vec<ProcessRecord> = table.iter().map(|e| ProcessRecord { pid: e.pid, ppid: e.parent_pid, start: None }).collect();

    // Pin everything reachable by parent id alone, then judge the links with the real ages.
    let mut pinned: HashMap<Pid, Process> = HashMap::new();
    for record in descendants(root.pid(), &links) {
        if let Ok(process) = Process::open_limited(record.pid, PROCESS_TERMINATE) {
            pinned.insert(record.pid, process);
        }
    }
    let mut aged = vec![ProcessRecord { pid: root.pid(), ppid: 0, start: Some(root.start()) }];
    aged.extend(table.iter().filter_map(|e| {
        let process = pinned.get(&e.pid)?;
        Some(ProcessRecord { pid: e.pid, ppid: e.parent_pid, start: Some(process.start()) })
    }));
    let accepted: Vec<&Process> = descendants(root.pid(), &aged)
        .into_iter()
        .filter(|record| record.start >= Some(root.start()))
        .filter_map(|record| pinned.get(&record.pid))
        .collect();

    let mut report = Vec::with_capacity(accepted.len() + 1);
    for process in std::iter::once(root).chain(accepted) {
        let result = if process.is_running() { process.terminate(super::TERMINATED_EXIT_CODE) } else { Ok(()) };
        report.push(TreeKill { pid: process.pid(), exe: exe.get(&process.pid()).cloned().unwrap_or_default(), result });
    }
    Ok(report)
}
