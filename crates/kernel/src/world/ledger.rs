//! **Writers, read this first: an INSERT into `world_ledger` whose `id` or `entry_key` already
//! exists is skipped silently — 0 rows changed, no UNIQUE error — whatever the conflict clause
//! (plain INSERT, OR IGNORE, OR REPLACE, upsert). That is how the table stays append-only. Always
//! check `changes()` (or `execute`'s count) to know whether the entry was written; only then note
//! it for `LEDGER_APPENDED`. An overdraft, by contrast, always fails the statement with
//! "world balance cannot go negative".**
//!
//! The coin ledger: `world_ledger` is the only source of truth and is append-only; the balances in
//! `world_balances` are kept by its trigger (sql/007_world.sql) and can always be rebuilt from it.
//! This file checks and rebuilds the balances at start-up, reads them, and (later) pages the ledger
//! and turns appended entries into `LEDGER_APPENDED`.

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::events::Appended;
use crate::error::{ApiError, ApiResult};

/// Account name of the company treasury in `world_balances` and `world_owned_items.owner`.
pub const TREASURY: &str = "treasury";

/// Account name of a member's wallet.
pub fn member_account(agent_id: &str) -> String {
    format!("member:{agent_id}")
}

/// Outcome of checking the balances against the ledger.
#[derive(Debug, PartialEq, Eq)]
pub enum Reconciled {
    /// Every stored balance equals the ledger's sum.
    Consistent,
    /// The listed accounts differed (or were missing or extra) and the table was rebuilt.
    Rebuilt { accounts: Vec<String> },
    /// The ledger sums to a negative balance for the listed accounts; nothing was changed.
    Corrupt { accounts: Vec<String> },
}

/// The balances the ledger adds up to: the treasury once any entry exists, and every member that
/// has an entry (the same rows the trigger creates).
pub fn ledger_balances(conn: &Connection) -> ApiResult<BTreeMap<String, i64>> {
    let mut sums = BTreeMap::new();
    let (entries, treasury): (i64, i64) =
        conn.query_row("SELECT count(*), coalesce(sum(treasury_delta), 0) FROM world_ledger", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if entries > 0 {
        sums.insert(TREASURY.to_string(), treasury);
    }
    let mut stmt =
        conn.prepare("SELECT 'member:' || agent_id, sum(member_delta) FROM world_ledger WHERE agent_id IS NOT NULL GROUP BY agent_id")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (account, sum) = row?;
        sums.insert(account, sum);
    }
    Ok(sums)
}

/// The rows of `world_balances`.
pub fn stored_balances(conn: &Connection) -> ApiResult<BTreeMap<String, i64>> {
    let mut stmt = conn.prepare("SELECT account, balance FROM world_balances")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Compares `world_balances` with the ledger. When they differ, the table is emptied and filled
/// from the ledger; when the ledger itself sums to a negative balance, nothing is touched. Runs in
/// the caller's transaction.
pub fn reconcile(conn: &Connection) -> ApiResult<Reconciled> {
    let expected = ledger_balances(conn)?;
    let negative: Vec<String> = expected.iter().filter(|(_, sum)| **sum < 0).map(|(account, _)| account.clone()).collect();
    if !negative.is_empty() {
        return Ok(Reconciled::Corrupt { accounts: negative });
    }
    let stored = stored_balances(conn)?;
    if stored == expected {
        return Ok(Reconciled::Consistent);
    }
    let mut accounts: Vec<String> = expected
        .iter()
        .filter(|(account, sum)| stored.get(*account) != Some(sum))
        .map(|(account, _)| account.clone())
        .chain(stored.keys().filter(|account| !expected.contains_key(*account)).cloned())
        .collect();
    accounts.sort();
    conn.execute("DELETE FROM world_balances", [])?;
    let mut insert = conn.prepare("INSERT INTO world_balances (account, balance) VALUES (?, ?)")?;
    for (account, sum) in &expected {
        insert.execute(rusqlite::params![account, sum])?;
    }
    Ok(Reconciled::Rebuilt { accounts })
}

/// `WorldBalances`: the treasury (0 before any entry) and every member with an account.
pub fn balances(conn: &Connection) -> ApiResult<Value> {
    let mut treasury = 0;
    let mut members = Map::new();
    for (account, balance) in stored_balances(conn)? {
        if account == TREASURY {
            treasury = balance;
        } else if let Some(agent) = account.strip_prefix("member:") {
            members.insert(agent.to_string(), json!(balance));
        }
    }
    Ok(json!({ "treasury": treasury, "members": members }))
}

/// `GET /api/world/ledger`: a `LedgerPage`, newest first. `agent_id` and `treasury_only` are
/// exclusive (checked by the route); `before` is a ledger id; `limit` is 1..=200.
pub fn page(conn: &Connection, agent_id: Option<&str>, treasury_only: bool, before: Option<i64>, limit: i64) -> ApiResult<Value> {
    let _ = (conn, agent_id, treasury_only, before, limit);
    Err(ApiError::not_implemented())
}

/// The `LEDGER_APPENDED` event for entries the database thread handed over after a job: the rows
/// that still exist with the same key (a rolled-back entry is skipped), with the balances after
/// them. `None` when no row is left. Runs on the database thread, after the writing job ended.
pub fn appended_event(conn: &Connection, appended: &[Appended]) -> ApiResult<Option<Value>> {
    let _ = (conn, appended);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    fn salary(conn: &Connection, key: &str, agent: &str, gross: i64) {
        let treasury = gross / 10;
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at)
             VALUES (?, 'salary', ?, ?, ?, ?, 'r', 't', 1, 0, 1, 1)",
            rusqlite::params![key, agent, gross, gross - treasury, treasury],
        )
        .unwrap();
    }

    fn treasury_purchase(conn: &Connection, key: &str, gross: i64) {
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES (?, 'purchase', NULL, ?, 0, ?, 'furniture.desk', '{}', 1)",
            rusqlite::params![key, gross, -gross],
        )
        .unwrap();
    }

    #[test]
    fn balances_follow_the_ledger_and_are_rebuilt_when_tampered_with() {
        let conn = util::test_conn("world-ledger");
        assert_eq!(reconcile(&conn).unwrap(), Reconciled::Consistent);
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 0, "members": {} }));
        salary(&conn, "salary:r:1", "codex", 300);
        salary(&conn, "salary:r:2", "claude", 100);
        treasury_purchase(&conn, "purchase:a", 20);
        assert_eq!(ledger_balances(&conn).unwrap(), stored_balances(&conn).unwrap());
        assert_eq!(reconcile(&conn).unwrap(), Reconciled::Consistent);
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 20, "members": { "claude": 90, "codex": 270 } }));

        conn.execute("UPDATE world_balances SET balance = 5000 WHERE account = 'member:codex'", []).unwrap();
        conn.execute("DELETE FROM world_balances WHERE account = 'treasury'", []).unwrap();
        conn.execute("INSERT INTO world_balances VALUES ('member:ghost', 7)", []).unwrap();
        assert_eq!(
            reconcile(&conn).unwrap(),
            Reconciled::Rebuilt { accounts: vec!["member:codex".into(), "member:ghost".into(), "treasury".into()] }
        );
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 20, "members": { "claude": 90, "codex": 270 } }));
        assert_eq!(reconcile(&conn).unwrap(), Reconciled::Consistent);
    }

    #[test]
    fn a_ledger_that_sums_below_zero_is_reported_and_left_alone() {
        let conn = util::test_conn("world-ledger-corrupt");
        salary(&conn, "salary:r:1", "codex", 100);
        // Only a hand-edited file gets here: without the trigger a purchase skips the balance test.
        conn.execute_batch("DROP TRIGGER world_ledger_post;").unwrap();
        treasury_purchase(&conn, "purchase:b", 500);
        let before = stored_balances(&conn).unwrap();
        assert_eq!(reconcile(&conn).unwrap(), Reconciled::Corrupt { accounts: vec!["treasury".into()] });
        assert_eq!(stored_balances(&conn).unwrap(), before);
    }
}
