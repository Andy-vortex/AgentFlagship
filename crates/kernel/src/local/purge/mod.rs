//! Read-only inventory (`plan`) and verification (`verify`) for clearing old history from a local
//! folder project's internal mirror (LK3-1).
//!
//! Nothing in this module can write, rename, or delete any file or mutate any Git repository. All
//! Git invocations are read-only and routed through `local::unmerged`. Any unreadable path, silent
//! Git failure, or unparseable output is reported explicitly as `Unclear` rather than `Absent` or
//! `Compliant`.

mod git_dir;
pub mod keep;
pub mod plan;
pub mod recover;
pub mod run;
mod scan_places;
pub mod verify;

#[cfg(test)]
mod acc_tests;
#[cfg(test)]
mod r2_tests;
#[cfg(test)]
mod recover_tests;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod tests;
