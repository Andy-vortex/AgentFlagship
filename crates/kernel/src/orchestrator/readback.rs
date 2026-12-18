//! The forced read-back of a worker's delivery (`readback` of readback.ts) and the comparison of
//! the staged commit with what was read (`readbackBlobs` of run-integration.ts).
//!
//! The functions are called from fixed points of `receipt.rs`, `worker.rs` and `git_run.rs`;
//! the read-back itself comes later (stage 1 gaps, block G2). For now nothing is read and no
//! blob is kept, so staging compares nothing. `prior_files` is complete.

#![allow(unused_variables)]

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::git_run::GitError;
use super::managed::Run;
use super::receipt::ReceiptInput;
use crate::worktree::Context;

/// Git blob id of each file a task delivered, or `deleted` (`Map<string,string>` of readback.ts).
pub type Blobs = BTreeMap<String, String>;

/// Files earlier attempts of the task delivered and the candidate holds (attempts with a commit
/// and a `PASSED` receipt).
pub fn prior_files(run: &Run, task_id: &str) -> Vec<String> {
    prior_in(&run.attempts(), task_id)
}

fn prior_in(attempts: &[Value], task_id: &str) -> Vec<String> {
    attempts
        .iter()
        .filter(|a| a["taskId"] == task_id && a["after"].as_str().is_some_and(|s| !s.is_empty()) && a["receipt"] == "PASSED")
        .flat_map(|a| a["files"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().map(str::to_string))
        .collect()
}

/// Reads back what the attempt wrote; an error message makes the delivery check fail. On success
/// the blobs are kept for `take_blobs`.
pub async fn readback(input: &ReceiptInput<'_>, ctx: &Context, files: &[Value]) -> Result<(), String> {
    Ok(())
}

/// The blobs the last successful read-back of a thread kept, taken for staging.
pub fn take_blobs(thread_id: &str) -> Option<Blobs> {
    None
}

/// The staged commit `snapshot` must change exactly the files that were read back, with the same
/// content (`DeliveryChangedError` otherwise). Read-only Git calls in `cwd`.
pub async fn verify_staged(cwd: &Path, expected_base: &str, snapshot: &str, blobs: &Blobs) -> Result<(), GitError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prior_files_come_from_passed_attempts_with_a_commit() {
        let attempts = [
            json!({"taskId": "t1", "after": "abc", "receipt": "PASSED", "files": ["a.ts", "b.ts"]}),
            json!({"taskId": "t1", "after": null, "receipt": "PASSED", "files": ["c.ts"]}),
            json!({"taskId": "t1", "after": "def", "receipt": "NEEDS_REWORK", "files": ["d.ts"]}),
            json!({"taskId": "t2", "after": "fed", "receipt": "PASSED", "files": ["e.ts"]}),
            json!({"taskId": "t1", "after": "", "receipt": "PASSED", "files": ["f.ts"]}),
            json!({"taskId": "t1", "after": "123", "receipt": "PASSED"}),
        ];
        assert_eq!(prior_in(&attempts, "t1"), ["a.ts", "b.ts"]);
        assert!(prior_in(&attempts, "t3").is_empty());
    }
}
