//! Quarantined work trees (`worktree_quarantine:v1` in `app_settings`, design
//! `stage1-process-containment.md` 3.4). Owned by K6; until then only the start hook exists and it
//! keeps the former start behavior (prune leftover work trees of deleted sessions).

use crate::server::Shared;
use crate::worktree::Worktrees;

/// Start-up clean-up of work trees, called once by `main` after the app state exists. It runs in a
/// background task and does not wait for it. Inside that task, quarantined work trees are to be
/// reclaimed first (design 3.4, "重启回收": entries whose folder is gone leave the list, folders
/// still in use stay, idle ones are cleaned up and then leave the list); then leftover work trees
/// of sessions that no longer exist are removed. `active_sessions` is `None` when the session list
/// could not be read, and then nothing is pruned.
///
/// Synchronous on purpose: K6 may set up process-wide quarantine state here before the task
/// starts. Until K6 there is no reclaim step.
pub fn clean_up_on_start(state: &Shared, worktrees: Worktrees, active_sessions: Option<Vec<String>>) {
    let _ = state;
    tokio::spawn(async move {
        if let Some(active) = active_sessions {
            worktrees.prune_stale(Some(&active)).await;
        }
    });
}
