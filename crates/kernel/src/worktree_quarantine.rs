//! Quarantined work trees (`worktree_quarantine:v1` in `app_settings`, design
//! `stage1-process-containment.md` 3.4). Owned by K6; until then only the start hook exists and it
//! does nothing.

use crate::server::Shared;
use crate::worktree::Worktrees;

/// Reclaims quarantined work trees at start (design 3.4, "重启回收"): entries whose folder is gone
/// leave the list, folders still in use stay, idle ones are cleaned up and then leave the list.
/// `main` runs it in the same background task as `Worktrees::prune_stale`, just before it, once
/// the database and the work tree manager are ready.
///
/// Empty until K6.
pub async fn reclaim_on_start(state: &Shared, worktrees: &Worktrees) {
    let _ = (state, worktrees);
}
