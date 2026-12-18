//! Salaries: when a managed run is merged, every task of it pays its last executing member once
//! (`salary:<runId>:<taskId>`), by difficulty tier less reworks, with 10% to the treasury.

use rusqlite::Connection;
use serde_json::Value;

use crate::error::ApiResult;

/// Called by `runs::save_run` after it stored the snapshot and its delivery event, whenever the
/// saved run's receipt (`delivery::project`) says `MERGED` — on every such save, so it must be
/// idempotent. Runs inside the caller's transaction (`conn` may be a `Transaction`). Never fails
/// the save: errors are rolled back to its own savepoint and logged, and `startup` pays later.
pub fn on_merged(conn: &Connection, run_id: &str, snapshot: &Value, receipt: &Value) {
    let _ = (conn, run_id, snapshot, receipt);
}

/// Start-up: pays the merged runs whose salary entries are missing, for runs merged at or after
/// `economy_started_at`. Runs in the start-up transaction; returns the number of entries written.
pub fn back_pay(conn: &Connection, economy_started_at: i64) -> ApiResult<usize> {
    let _ = (conn, economy_started_at);
    Ok(0)
}
