//! What containment reports about a tree (design 2.0 `members()`, 4.2 `exitConfirmation`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::identity::{Identity, Pid};

/// How a live member was attributed to an executor (design 2.0). Not every platform produces every
/// value: `Job` is Windows only; `ProcessGroup` and `Session` only on POSIX while the leader is
/// pinned; `Subtree` on Linux (the shim's descendants) and macOS (descendants of a live leader);
/// `Token` wherever another process's environment is readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HowFound {
    Job,
    Subtree,
    #[serde(rename = "pgid")]
    ProcessGroup,
    #[serde(rename = "sid")]
    Session,
    Token,
}

/// A live process that belongs to an executor, with its identity at the time it was listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Member {
    #[serde(flatten)]
    pub id: Identity,
    pub how_found: HowFound,
}

/// The two stop steps (design 2.0 `terminate_all(Polite|Forced)`, 3.3). Each platform maps them:
/// POSIX `SIGTERM`/`SIGKILL`; Windows `\x03` on the terminal (plus `taskkill /T` without `/F`) and
/// `TerminateJobObject`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stop {
    Polite,
    Forced,
}

/// Which containment an executor ran under; the `exitConfirmation.containment` value of 4.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Containment {
    /// Windows: a kill-on-close Job Object (2.1).
    Job,
    /// Linux: a subreaper shim connected to the kernel (2.2).
    Subreaper,
    /// macOS, or Linux without the shim: process group, session and token only (2.3).
    Group,
    /// Containment could not be set up and a weaker fallback is in use (2.1, 2.2.1).
    Degraded,
}

/// How strongly a process's identity was held when it was signalled (design 2.3, 5): through a
/// handle or pidfd (no reuse window) or only by comparing the start time right before the signal
/// (a small window remains; macOS, and Linux without pidfd).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdentityStrength {
    Handle,
    Pidfd,
    StartTime,
}

/// Whether a folder is used by running processes (design 2.1 "只能发现", 2.2, 3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirUse {
    /// Nothing found using it.
    Idle,
    /// In use. POSIX lists the processes whose current directory is inside; Windows can only tell
    /// that the folder is held (`pids` empty).
    InUse { pids: Vec<Pid> },
    /// The folder does not exist.
    Missing(PathBuf),
}

impl DirUse {
    pub fn in_use(&self) -> bool {
        matches!(self, DirUse::InUse { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::StartTime;

    #[test]
    fn wire_names_follow_the_design() {
        let m = Member { id: Identity::new(10, StartTime(3)), how_found: HowFound::ProcessGroup };
        assert_eq!(serde_json::to_string(&m).unwrap(), r#"{"pid":10,"start":3,"how_found":"pgid"}"#);
        assert_eq!(serde_json::to_string(&HowFound::Session).unwrap(), r#""sid""#);
        assert_eq!(serde_json::to_string(&Containment::Subreaper).unwrap(), r#""subreaper""#);
        assert_eq!(serde_json::to_string(&IdentityStrength::StartTime).unwrap(), r#""start-time""#);
        assert!(DirUse::InUse { pids: vec![] }.in_use());
        assert!(!DirUse::Idle.in_use());
    }
}
