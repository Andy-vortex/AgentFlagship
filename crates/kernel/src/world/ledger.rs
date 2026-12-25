//! **Writers, read this first: an INSERT into `world_ledger` whose `id` or `entry_key` already
//! exists is skipped silently — 0 rows changed, no UNIQUE error — whatever the conflict clause
//! (plain INSERT, OR IGNORE, OR REPLACE, upsert). That is how the table stays append-only. Always
//! check `changes()` (or `execute`'s count) to know whether the entry was written; only then note
//! it for `LEDGER_APPENDED`. An overdraft, by contrast, always fails the statement with
//! "world balance cannot go negative".** `append` below does the check for you.
//!
//! The coin ledger: `world_ledger` is the only source of truth and is append-only; the balances in
//! `world_balances` are kept by its trigger (sql/007_world.sql) and can always be rebuilt from it.
//! This file appends entries, checks and rebuilds the balances at start-up, reads balances,
//! inventory and pages of the ledger, and turns appended entries into `LEDGER_APPENDED`.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use super::events::Appended;
use crate::error::{ApiError, ApiResult};
use crate::logging;

/// Account name of the company treasury in `world_balances` and `world_owned_items.owner`.
pub const TREASURY: &str = "treasury";

/// Account name of a member's wallet.
pub fn member_account(agent_id: &str) -> String {
    format!("member:{agent_id}")
}

/// Why an entry moves money, with the columns only that kind fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detail<'a> {
    /// A salary (`entry_key` = `salary:<runId>:<taskId>`); the amounts are only ever positive.
    Salary {
        run_id: &'a str,
        task_id: &'a str,
        session_id: &'a str,
        task_title: &'a str,
        base_tier: i64,
        rework_count: i64,
        final_tier: i64,
        /// The multiplier in percent this salary was paid with (`payroll::gross_of`).
        pay_multiplier_pct: i64,
        /// The treasury's share in percent this salary was split with (`payroll::split`).
        treasury_pct: i64,
    },
    /// A purchase (`entry_key` = `purchase:<requestId>`); `request_json` is the normalized
    /// request used to tell a retry from a reused key.
    Purchase { item_id: &'a str, request_json: &'a str },
    /// A milestone's coins for the treasury (`entry_key` = `milestone:<id>`).
    Bonus { milestone_id: &'a str },
    /// An item a milestone gives (`entry_key` = `milestone:<id>:item`, for a member's own copy with
    /// `:<agentId>` after it); `gross` is its catalog price and no money moves.
    Reward { milestone_id: &'a str, item_id: &'a str },
}

/// One ledger entry to append. `member_delta` goes to `agent_id`'s wallet (no wallet when
/// `agent_id` is `None`), `treasury_delta` to the treasury. The table's CHECKs hold the shape:
/// a salary pays `member_delta + treasury_delta = gross`, both ≥ 0; a purchase takes `gross` from
/// exactly one of the two; a bonus pays `gross` to the treasury; a reward moves nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry<'a> {
    pub entry_key: String,
    pub agent_id: Option<&'a str>,
    pub gross: i64,
    pub member_delta: i64,
    pub treasury_delta: i64,
    pub detail: Detail<'a>,
    pub created_at: i64,
}

/// Appends one entry in the caller's transaction; the trigger moves the balances in the same
/// statement. `Some` with the new id when it was written, `None` when an entry with that key
/// already exists (nothing changed). A salary records the multiplier it was paid with
/// (`pay_multiplier_pct`, 100 on every other kind) and the share it was split with (`treasury_pct`),
/// and is refused, with nothing written, when its amounts are not
/// `payroll::split(gross, treasury_pct)`. An overdraft or a broken CHECK is an error and changes
/// nothing. Does not note the entry for `LEDGER_APPENDED`: the caller does that
/// (`events::note_appended`) once it knows its own work will not be rolled back to a savepoint.
pub fn append(conn: &Connection, entry: &NewEntry) -> ApiResult<Option<Appended>> {
    let (kind, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, item_id, request_json, treasury_pct) =
        match &entry.detail {
            Detail::Salary { run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, treasury_pct, .. } => (
                "salary",
                Some(*run_id),
                Some(*task_id),
                Some(*session_id),
                Some(*task_title),
                Some(*base_tier),
                Some(*rework_count),
                Some(*final_tier),
                None,
                None,
                Some(*treasury_pct),
            ),
            Detail::Purchase { item_id, request_json } => {
                ("purchase", None, None, None, None, None, None, None, Some(*item_id), Some(*request_json), None)
            }
            Detail::Bonus { .. } => ("bonus", None, None, None, None, None, None, None, None, None, None),
            Detail::Reward { item_id, .. } => ("reward", None, None, None, None, None, None, None, Some(*item_id), None, None),
        };
    let milestone_id = match &entry.detail {
        Detail::Bonus { milestone_id } | Detail::Reward { milestone_id, .. } => Some(*milestone_id),
        Detail::Salary { .. } | Detail::Purchase { .. } => None,
    };
    let pay_multiplier_pct = match &entry.detail {
        Detail::Salary { pay_multiplier_pct, .. } => *pay_multiplier_pct,
        Detail::Purchase { .. } | Detail::Bonus { .. } | Detail::Reward { .. } => super::payroll::NO_MULTIPLIER,
    };
    if let Detail::Salary { treasury_pct, .. } = &entry.detail {
        let want = super::payroll::split(entry.gross, *treasury_pct);
        if (entry.member_delta, entry.treasury_delta) != (want.member, want.treasury) {
            logging::warn(
                "WORLD",
                "工资分账与记账比例不一致，拒绝写账",
                json!({ "entryKey": entry.entry_key, "gross": entry.gross, "memberDelta": entry.member_delta, "treasuryDelta": entry.treasury_delta, "treasuryPct": treasury_pct,
                        "expectedMember": want.member, "expectedTreasury": want.treasury }),
            );
            return Err(ApiError::internal(format!(
                "salary {} of {} split {}/{} does not match treasury_pct {} ({}/{})",
                entry.entry_key, entry.gross, entry.member_delta, entry.treasury_delta, treasury_pct, want.member, want.treasury
            )));
        }
    }
    let written = conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, session_id, task_title,
                                   base_tier, rework_count, final_tier, item_id, request_json, created_at, treasury_pct, milestone_id,
                                   pay_multiplier_pct)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            entry.entry_key,
            kind,
            entry.agent_id,
            entry.gross,
            entry.member_delta,
            entry.treasury_delta,
            run_id,
            task_id,
            session_id,
            task_title,
            base_tier,
            rework_count,
            final_tier,
            item_id,
            request_json,
            entry.created_at,
            treasury_pct,
            milestone_id,
            pay_multiplier_pct
        ],
    )?;
    if written == 0 {
        return Ok(None);
    }
    Ok(Some(Appended { id: conn.last_insert_rowid(), entry_key: entry.entry_key.clone() }))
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
    ledger_balances_through(conn, i64::MAX)
}

/// `ledger_balances` counting only the entries with `id <= head`.
fn ledger_balances_through(conn: &Connection, head: i64) -> ApiResult<BTreeMap<String, i64>> {
    let mut sums = BTreeMap::new();
    let (entries, treasury): (i64, i64) =
        conn.query_row("SELECT count(*), coalesce(sum(treasury_delta), 0) FROM world_ledger WHERE id <= ?", [head], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if entries > 0 {
        sums.insert(TREASURY.to_string(), treasury);
    }
    let mut stmt = conn.prepare(
        "SELECT 'member:' || agent_id, sum(member_delta) FROM world_ledger WHERE agent_id IS NOT NULL AND id <= ? GROUP BY agent_id",
    )?;
    for row in stmt.query_map([head], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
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

/// `WorldBalances` from account rows: the treasury (0 before any entry) and every member with an
/// account.
fn balances_json(accounts: BTreeMap<String, i64>) -> Value {
    let mut treasury = 0;
    let mut members = Map::new();
    for (account, balance) in accounts {
        if account == TREASURY {
            treasury = balance;
        } else if let Some(agent) = account.strip_prefix("member:") {
            members.insert(agent.to_string(), json!(balance));
        }
    }
    json!({ "treasury": treasury, "members": members })
}

/// `WorldBalances` now (from `world_balances`).
pub fn balances(conn: &Connection) -> ApiResult<Value> {
    Ok(balances_json(stored_balances(conn)?))
}

/// `WorldBalances` right after the entry `head`: the ledger summed up to it. Entries are written
/// by one thread, so ids grow in commit order and this is the state a client sees once it has
/// applied every entry up to `head`.
pub fn balances_through(conn: &Connection, head: i64) -> ApiResult<Value> {
    Ok(balances_json(ledger_balances_through(conn, head)?))
}

/// The highest ledger id, 0 for an empty ledger (`WorldSnapshot.ledgerHead`).
pub fn head(conn: &Connection) -> ApiResult<i64> {
    Ok(conn.query_row("SELECT coalesce(max(id), 0) FROM world_ledger", [], |r| r.get(0))?)
}

fn owned_json(row: &Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, String>("id")?,
        "itemId": row.get::<_, String>("item_id")?,
        "owner": row.get::<_, String>("owner")?,
        "acquiredAt": row.get::<_, i64>("acquired_at")?,
        "ledgerId": row.get::<_, i64>("ledger_id")?,
    }))
}

/// Every owned item (`OwnedItem[]`, `WorldSnapshot.inventory`), oldest first. Purchases and
/// milestones write these rows; this only reads them.
pub fn inventory(conn: &Connection) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare("SELECT id, item_id, owner, acquired_at, ledger_id FROM world_owned_items ORDER BY ledger_id, id")?;
    let rows = stmt.query_map([], owned_json)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The `OwnedItem` a purchase or reward entry added, if any.
pub fn owned_by_entry(conn: &Connection, ledger_id: i64) -> ApiResult<Option<Value>> {
    Ok(conn
        .query_row("SELECT id, item_id, owner, acquired_at, ledger_id FROM world_owned_items WHERE ledger_id = ?", [ledger_id], owned_json)
        .optional()?)
}

/// Checks that purchases, rewards and owned items match one to one: every purchase or reward
/// entry has exactly one owned item, of its item, owned by the account that paid or received it
/// (`member:<agentId>`, or `treasury` when `agent_id` is NULL), and every owned item belongs to a
/// purchase or reward entry (bonus entries never own an item). Purchases and rewards write both in
/// one transaction, so a mismatch means the file was edited by hand. Returns one line per problem
/// (empty when consistent); changes nothing.
pub fn check_inventory(conn: &Connection) -> ApiResult<Vec<String>> {
    let mut problems = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT l.id, l.kind, l.item_id, coalesce('member:' || l.agent_id, 'treasury'), count(o.id), min(o.item_id), min(o.owner), max(o.item_id), max(o.owner)
         FROM world_ledger l LEFT JOIN world_owned_items o ON o.ledger_id = l.id
         WHERE l.kind IN ('purchase', 'reward') GROUP BY l.id ORDER BY l.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
        ))
    })?;
    for row in rows {
        let (id, kind, item, payer, count, min_item, min_owner, max_item, max_owner) = row?;
        if count != 1 {
            problems.push(format!("{kind} {id} has {count} owned items"));
        } else if min_item != item || max_item != item || min_owner.as_deref() != Some(payer.as_str()) || max_owner != min_owner {
            problems.push(format!("{kind} {id} and its owned item disagree on item or owner"));
        }
    }
    let mut stmt = conn.prepare(
        "SELECT CASE typeof(o.id) WHEN 'text' THEN o.id ELSE 'with the id ' || quote(o.id) END
         FROM world_owned_items o LEFT JOIN world_ledger l ON l.id = o.ledger_id
         WHERE l.id IS NULL OR l.kind NOT IN ('purchase', 'reward') ORDER BY o.id",
    )?;
    for orphan in stmt.query_map([], |r| r.get::<_, String>(0))? {
        problems.push(format!("owned item {} has no purchase or reward entry", orphan?));
    }
    Ok(problems)
}

/// The ledger part of `WorldSnapshot`, read in one job: `balances`, `inventory`, `ledgerHead`
/// and `catalogVersion`.
pub fn snapshot_fields(conn: &Connection) -> ApiResult<Map<String, Value>> {
    let mut fields = Map::new();
    fields.insert("balances".into(), balances(conn)?);
    fields.insert("inventory".into(), Value::Array(inventory(conn)?));
    fields.insert("catalogVersion".into(), super::catalog::catalog()["version"].clone());
    fields.insert("ledgerHead".into(), json!(head(conn)?));
    Ok(fields)
}

/// Columns of `entry_json`.
const ENTRY_COLUMNS: &str = "l.id, l.entry_key, l.kind, l.agent_id, l.gross, l.member_delta, l.treasury_delta, l.run_id, l.task_id,
     l.session_id, l.task_title, l.base_tier, l.rework_count, l.final_tier, l.pay_multiplier_pct, l.item_id, l.milestone_id, l.created_at, o.id AS owned_id";
const ENTRY_FROM: &str = "world_ledger l LEFT JOIN world_owned_items o ON o.ledger_id = l.id";

/// One `LedgerEntry` from a row selected with `ENTRY_COLUMNS`.
fn entry_json(row: &Row) -> rusqlite::Result<Value> {
    let kind: String = row.get("kind")?;
    let mut entry = json!({
        "id": row.get::<_, i64>("id")?,
        "kind": kind,
        "createdAt": row.get::<_, i64>("created_at")?,
        "agentId": row.get::<_, Option<String>>("agent_id")?,
        "gross": row.get::<_, i64>("gross")?,
        "memberDelta": row.get::<_, i64>("member_delta")?,
        "treasuryDelta": row.get::<_, i64>("treasury_delta")?,
    });
    let text = |column: &str| -> rusqlite::Result<String> { Ok(row.get::<_, Option<String>>(column)?.unwrap_or_default()) };
    if kind == "salary" {
        entry["salary"] = json!({
            "runId": text("run_id")?,
            "taskId": text("task_id")?,
            "sessionId": text("session_id")?,
            "taskTitle": text("task_title")?,
            "baseTier": row.get::<_, i64>("base_tier")?,
            "reworkCount": row.get::<_, i64>("rework_count")?,
            "finalTier": row.get::<_, i64>("final_tier")?,
            "payMultiplierPct": row.get::<_, i64>("pay_multiplier_pct")?,
        });
    } else if kind == "bonus" {
        entry["bonus"] = json!({ "milestoneId": text("milestone_id")? });
    } else if kind == "reward" {
        entry["reward"] = json!({ "milestoneId": text("milestone_id")?, "itemId": text("item_id")?, "ownedId": text("owned_id")? });
    } else {
        let key = text("entry_key")?;
        entry["purchase"] = json!({
            "itemId": text("item_id")?,
            "ownedId": text("owned_id")?,
            "requestId": key.strip_prefix("purchase:").unwrap_or(&key),
        });
    }
    Ok(entry)
}

/// One `LedgerEntry` by id, if it exists.
pub fn entry(conn: &Connection, id: i64) -> ApiResult<Option<Value>> {
    Ok(conn.query_row(&format!("SELECT {ENTRY_COLUMNS} FROM {ENTRY_FROM} WHERE l.id = ?"), [id], entry_json).optional()?)
}

/// Default and largest page size of `GET /api/world/ledger`.
pub const PAGE_DEFAULT: i64 = 50;
pub const PAGE_MAX: i64 = 200;

/// A checked `LedgerQuery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerQuery {
    pub agent_id: Option<String>,
    pub treasury_only: bool,
    pub before: Option<i64>,
    pub limit: i64,
}

impl Default for LedgerQuery {
    fn default() -> Self {
        LedgerQuery { agent_id: None, treasury_only: false, before: None, limit: PAGE_DEFAULT }
    }
}

fn invalid_query(message: &str) -> ApiError {
    ApiError::bad_request(message, "INVALID_LEDGER_QUERY")
}

/// An agent id as a path or query value: 1..128 of `[A-Za-z0-9._:@-]`.
fn valid_agent_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:@-".contains(&b))
}

/// A whole number written in plain decimal digits (no sign, no spaces, no exponent).
fn whole_number(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl LedgerQuery {
    /// Reads the query string of `GET /api/world/ledger`. Unknown parameters are ignored, like
    /// unknown fields elsewhere; a known one that is empty or malformed is 400
    /// `INVALID_LEDGER_QUERY`.
    pub fn parse(query: &HashMap<String, String>) -> ApiResult<LedgerQuery> {
        let mut out = LedgerQuery::default();
        if let Some(agent) = query.get("agentId") {
            if !valid_agent_id(agent) {
                return Err(invalid_query("agentId 应为 1–128 位字母、数字或 ._:@-"));
            }
            out.agent_id = Some(agent.clone());
        }
        if let Some(account) = query.get("account") {
            if account != TREASURY {
                return Err(invalid_query("account 只能是 treasury"));
            }
            out.treasury_only = true;
        }
        if out.agent_id.is_some() && out.treasury_only {
            return Err(invalid_query("agentId 和 account 只能给一个"));
        }
        if let Some(before) = query.get("before") {
            out.before = Some(whole_number(before).filter(|b| *b > 0).ok_or_else(|| invalid_query("before 应为正整数账本编号"))?);
        }
        if let Some(limit) = query.get("limit") {
            out.limit = whole_number(limit)
                .filter(|l| (1..=PAGE_MAX).contains(l))
                .ok_or_else(|| invalid_query(&format!("limit 应为 1–{PAGE_MAX} 的整数")))?;
        }
        Ok(out)
    }
}

/// `GET /api/world/ledger`: a `LedgerPage`, newest first. `nextBefore` is the id of the last
/// entry of the page when older entries match the query, else null.
pub fn page(conn: &Connection, query: &LedgerQuery) -> ApiResult<Value> {
    let mut sql = format!("SELECT {ENTRY_COLUMNS} FROM {ENTRY_FROM} WHERE l.id < ?1");
    if query.agent_id.is_some() {
        sql.push_str(" AND l.agent_id = ?2");
    } else if query.treasury_only {
        sql.push_str(" AND l.treasury_delta != 0");
    }
    sql.push_str(if query.agent_id.is_some() { " ORDER BY l.id DESC LIMIT ?3" } else { " ORDER BY l.id DESC LIMIT ?2" });
    let before = query.before.unwrap_or(i64::MAX);
    let fetch = query.limit + 1;
    let mut stmt = conn.prepare(&sql)?;
    let rows = match &query.agent_id {
        Some(agent) => stmt.query_map(params![before, agent, fetch], entry_json)?.collect::<Result<Vec<_>, _>>()?,
        None => stmt.query_map(params![before, fetch], entry_json)?.collect::<Result<Vec<_>, _>>()?,
    };
    let mut entries = rows;
    let more = entries.len() as i64 > query.limit;
    entries.truncate(query.limit as usize);
    let next = if more { entries.last().map(|e| e["id"].clone()).unwrap_or(Value::Null) } else { Value::Null };
    Ok(json!({ "entries": entries, "nextBefore": next }))
}

/// The `LEDGER_APPENDED` event for entries the database thread handed over after a job: the rows
/// that still exist with the same key (a rolled-back entry is skipped), oldest first, with the
/// balances right after the newest of them and, for purchases and rewards, the items they added. `None` when
/// no row is left. Runs on the database thread, after the writing job ended.
pub fn appended_event(conn: &Connection, appended: &[Appended]) -> ApiResult<Option<Value>> {
    let mut found: Vec<(i64, Value)> = Vec::new();
    for note in appended {
        if found.iter().any(|(id, _)| *id == note.id) {
            continue;
        }
        let key: Option<String> = conn.query_row("SELECT entry_key FROM world_ledger WHERE id = ?", [note.id], |r| r.get(0)).optional()?;
        if key.as_deref() != Some(note.entry_key.as_str()) {
            continue;
        }
        if let Some(entry) = entry(conn, note.id)? {
            found.push((note.id, entry));
        }
    }
    let Some(newest) = found.iter().map(|(id, _)| *id).max() else {
        return Ok(None);
    };
    found.sort_by_key(|(id, _)| *id);
    let mut acquired = Vec::new();
    for (id, _) in &found {
        let mut stmt =
            conn.prepare("SELECT id, item_id, owner, acquired_at, ledger_id FROM world_owned_items WHERE ledger_id = ? ORDER BY id")?;
        for item in stmt.query_map([id], owned_json)? {
            acquired.push(item?);
        }
    }
    let mut event = json!({
        "type": "LEDGER_APPENDED",
        "entries": found.into_iter().map(|(_, entry)| entry).collect::<Vec<_>>(),
        "balances": balances_through(conn, newest)?,
    });
    if !acquired.is_empty() {
        event["acquired"] = Value::Array(acquired);
    }
    Ok(Some(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    fn salary(conn: &Connection, key: &str, agent: &str, gross: i64) {
        let treasury = gross / 10;
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES (?, 'salary', ?, ?, ?, ?, 'r', 't', 1, 0, 1, 1, 10)",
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

    fn salary_entry<'a>(key: &str, agent: &'a str, final_tier: i64) -> NewEntry<'a> {
        let gross = 100 * final_tier;
        NewEntry {
            entry_key: key.to_string(),
            agent_id: Some(agent),
            gross,
            member_delta: gross - gross / 10,
            treasury_delta: gross / 10,
            detail: Detail::Salary {
                run_id: "run_a",
                task_id: "core",
                session_id: "s1",
                task_title: "标题",
                base_tier: final_tier,
                rework_count: 0,
                final_tier,
                pay_multiplier_pct: 100,
                treasury_pct: 10,
            },
            created_at: 7,
        }
    }

    #[test]
    fn append_writes_once_and_moves_both_balances_in_the_same_statement() {
        let conn = util::test_conn("world-ledger-append");
        let first = append(&conn, &salary_entry("salary:run_a:core", "codex", 3)).unwrap().expect("written");
        assert_eq!(first, Appended { id: 1, entry_key: "salary:run_a:core".into() });
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 30, "members": { "codex": 270 } }));
        // The same key again: nothing written, no error, balances unchanged.
        assert_eq!(append(&conn, &salary_entry("salary:run_a:core", "codex", 3)).unwrap(), None);
        assert_eq!(append(&conn, &salary_entry("salary:run_a:core", "claude", 1)).unwrap(), None);
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 30, "members": { "codex": 270 } }));
        assert_eq!(head(&conn).unwrap(), 1);

        // A purchase the treasury cannot pay fails the statement and leaves everything as it was.
        let overdraft = NewEntry {
            entry_key: "purchase:req-12345678".into(),
            agent_id: None,
            gross: 31,
            member_delta: 0,
            treasury_delta: -31,
            detail: Detail::Purchase { item_id: "furniture.desk", request_json: "{}" },
            created_at: 8,
        };
        let error = append(&conn, &overdraft).unwrap_err();
        assert!(error.message.contains("cannot go negative") || format!("{error:?}").contains("cannot go negative"), "{error:?}");
        assert_eq!(head(&conn).unwrap(), 1);
        let paid = NewEntry { gross: 30, treasury_delta: -30, ..overdraft };
        let written = append(&conn, &paid).unwrap().unwrap();
        assert_eq!(written.id, 2, "ids grow by one; the refused insert used none");
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 0, "members": { "codex": 270 } }));
        // A salary row that does not add up is refused by the table.
        let broken = NewEntry { member_delta: 271, ..salary_entry("salary:run_b:core", "codex", 3) };
        assert!(append(&conn, &broken).is_err());
        assert_eq!(head(&conn).unwrap(), 2);
    }

    fn split_entry(key: &str, gross: i64, member_delta: i64, treasury_delta: i64, treasury_pct: i64) -> NewEntry<'static> {
        NewEntry {
            entry_key: key.to_string(),
            agent_id: Some("codex"),
            gross,
            member_delta,
            treasury_delta,
            detail: Detail::Salary {
                run_id: "run_a",
                task_id: "core",
                session_id: "s1",
                task_title: "标题",
                base_tier: 1,
                rework_count: 0,
                final_tier: 1,
                pay_multiplier_pct: 100,
                treasury_pct,
            },
            created_at: 7,
        }
    }

    #[test]
    fn append_refuses_a_salary_whose_split_does_not_match_its_treasury_pct() {
        let conn = util::test_conn("world-ledger-split");
        // (gross, member, treasury, percent) that payroll::split would not give: refused, nothing written.
        for (gross, member, treasury, pct) in [(100, 90, 10, 20), (100, 81, 19, 20), (51, 40, 11, 20), (51, 41, 10, 10), (9, 8, 1, 10)] {
            let error = append(&conn, &split_entry("salary:run_x:core", gross, member, treasury, pct)).unwrap_err();
            assert!(format!("{error:?}").contains("does not match treasury_pct"), "{gross} {member}/{treasury} at {pct}%: {error:?}");
        }
        assert_eq!(head(&conn).unwrap(), 0, "nothing was written");
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 0, "members": {} }));
        // The split payroll::split gives is written, with the percent it was split with.
        for (key, gross, member, treasury, pct) in
            [("salary:r:1", 51, 41, 10, 20), ("salary:r:2", 9, 9, 0, 10), ("salary:r:3", 100, 80, 20, 20)]
        {
            append(&conn, &split_entry(key, gross, member, treasury, pct)).unwrap().expect("written");
        }
        let mut stmt = conn.prepare("SELECT gross, member_delta, treasury_delta, treasury_pct FROM world_ledger ORDER BY id").unwrap();
        let rows: Vec<(i64, i64, i64, i64)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(rows, vec![(51, 41, 10, 20), (9, 9, 0, 10), (100, 80, 20, 20)]);
        assert_eq!(balances(&conn).unwrap(), json!({ "treasury": 30, "members": { "codex": 130 } }));
        // A wrong split under a key that already exists is refused too, not skipped.
        assert!(append(&conn, &split_entry("salary:r:3", 100, 90, 10, 20)).is_err());
        assert_eq!(head(&conn).unwrap(), 3);
    }

    #[test]
    fn entries_read_back_with_their_salary_or_purchase_detail() {
        let conn = util::test_conn("world-ledger-entry");
        append(&conn, &salary_entry("salary:run_a:core", "codex", 2)).unwrap();
        assert_eq!(
            entry(&conn, 1).unwrap().unwrap(),
            json!({
                "id": 1, "kind": "salary", "createdAt": 7, "agentId": "codex", "gross": 200, "memberDelta": 180, "treasuryDelta": 20,
                "salary": { "runId": "run_a", "taskId": "core", "sessionId": "s1", "taskTitle": "标题", "baseTier": 2, "reworkCount": 0, "finalTier": 2, "payMultiplierPct": 100 }
            })
        );
        let purchase = NewEntry {
            entry_key: "purchase:req-abcdefgh".into(),
            agent_id: Some("codex"),
            gross: 60,
            member_delta: -60,
            treasury_delta: 0,
            detail: Detail::Purchase { item_id: "apparel.top.hoodie-blue", request_json: "{}" },
            created_at: 9,
        };
        append(&conn, &purchase).unwrap().unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0123456789abcdef', 'apparel.top.hoodie-blue', 'member:codex', 2, 9)",
            [],
        )
        .unwrap();
        assert_eq!(
            entry(&conn, 2).unwrap().unwrap(),
            json!({
                "id": 2, "kind": "purchase", "createdAt": 9, "agentId": "codex", "gross": 60, "memberDelta": -60, "treasuryDelta": 0,
                "purchase": { "itemId": "apparel.top.hoodie-blue", "ownedId": "own_0123456789abcdef", "requestId": "req-abcdefgh" }
            })
        );
        assert_eq!(entry(&conn, 3).unwrap(), None);
        assert_eq!(
            inventory(&conn).unwrap(),
            vec![
                json!({ "id": "own_0123456789abcdef", "itemId": "apparel.top.hoodie-blue", "owner": "member:codex", "acquiredAt": 9, "ledgerId": 2 })
            ]
        );
    }

    #[test]
    fn the_snapshot_fields_carry_balances_inventory_and_the_ledger_head() {
        let conn = util::test_conn("world-ledger-snapshot");
        let empty = snapshot_fields(&conn).unwrap();
        assert_eq!(Value::Object(empty.clone())["ledgerHead"], 0, "an empty ledger has head 0");
        assert_eq!(empty["balances"], json!({ "treasury": 0, "members": {} }));
        assert_eq!(empty["inventory"], json!([]));
        assert_eq!(empty["catalogVersion"], super::super::catalog::catalog()["version"]);
        salary(&conn, "salary:r:1", "codex", 300);
        salary(&conn, "salary:r:2", "claude", 100);
        let fields = snapshot_fields(&conn).unwrap();
        assert_eq!(fields["ledgerHead"], 2);
        assert_eq!(fields["balances"], json!({ "treasury": 40, "members": { "claude": 90, "codex": 270 } }));
    }

    fn query(pairs: &[(&str, &str)]) -> ApiResult<LedgerQuery> {
        LedgerQuery::parse(&pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn ledger_queries_are_checked() {
        assert_eq!(query(&[]).unwrap(), LedgerQuery { agent_id: None, treasury_only: false, before: None, limit: 50 });
        assert_eq!(
            query(&[("agentId", "codex"), ("before", "12"), ("limit", "200"), ("other", "x")]).unwrap(),
            LedgerQuery { agent_id: Some("codex".into()), treasury_only: false, before: Some(12), limit: 200 }
        );
        assert!(query(&[("account", "treasury"), ("limit", "1")]).unwrap().treasury_only);
        let long = "a".repeat(128);
        assert!(query(&[("agentId", &long)]).is_ok());
        let too_long = "a".repeat(129);
        for bad in [
            vec![("agentId", "codex"), ("account", "treasury")],
            vec![("account", "member")],
            vec![("account", "")],
            vec![("agentId", "")],
            vec![("agentId", "a b")],
            vec![("agentId", too_long.as_str())],
            vec![("before", "0")],
            vec![("before", "-1")],
            vec![("before", "abc")],
            vec![("before", "1.5")],
            vec![("before", "")],
            vec![("before", "+3")],
            vec![("before", "99999999999999999999")],
            vec![("limit", "0")],
            vec![("limit", "201")],
            vec![("limit", "ten")],
            vec![("limit", "1.5")],
            vec![("limit", "-5")],
            vec![("limit", "+5")],
            vec![("limit", "5e1")],
            vec![("limit", " 5")],
            vec![("limit", "")],
        ] {
            let error = query(&bad).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (400, Some("INVALID_LEDGER_QUERY")), "{bad:?}");
        }
    }

    fn ids(page: &Value) -> Vec<i64> {
        page["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect()
    }

    #[test]
    fn the_ledger_pages_newest_first() {
        let conn = util::test_conn("world-ledger-page");
        let all = |before: Option<i64>, limit: i64| page(&conn, &LedgerQuery { before, limit, ..LedgerQuery::default() }).unwrap();
        assert_eq!(all(None, 50), json!({ "entries": [], "nextBefore": null }), "empty ledger");

        // ids 1..=5: salaries to codex (1, 3, 5) and claude (2, 4); a treasury purchase as 6.
        for i in 1..=5 {
            salary(&conn, &format!("salary:r:{i}"), if i % 2 == 1 { "codex" } else { "claude" }, 100 * i);
        }
        treasury_purchase(&conn, "purchase:p", 50);

        let exact = all(None, 6);
        assert_eq!((ids(&exact), exact["nextBefore"].clone()), (vec![6, 5, 4, 3, 2, 1], Value::Null), "exactly one page");
        let first = all(None, 4);
        assert_eq!((ids(&first), first["nextBefore"].clone()), (vec![6, 5, 4, 3], json!(3)));
        let second = all(Some(3), 4);
        assert_eq!((ids(&second), second["nextBefore"].clone()), (vec![2, 1], Value::Null));
        // `before` is exclusive and may point past the end or at a gap.
        assert_eq!(ids(&all(Some(1), 10)), Vec::<i64>::new());
        assert_eq!(ids(&all(Some(2), 10)), vec![1]);
        assert_eq!(ids(&all(Some(1000), 2)), vec![6, 5]);
        let paged = all(Some(5), 2);
        assert_eq!((ids(&paged), paged["nextBefore"].clone()), (vec![4, 3], json!(3)));

        let member = |agent: &str, before: Option<i64>, limit: i64| {
            page(&conn, &LedgerQuery { agent_id: Some(agent.into()), before, limit, ..LedgerQuery::default() }).unwrap()
        };
        let codex = member("codex", None, 2);
        assert_eq!((ids(&codex), codex["nextBefore"].clone()), (vec![5, 3], json!(3)));
        let codex = member("codex", Some(3), 2);
        assert_eq!((ids(&codex), codex["nextBefore"].clone()), (vec![1], Value::Null));
        assert_eq!(ids(&member("claude", None, 50)), vec![4, 2]);
        assert_eq!(member("nobody", None, 50), json!({ "entries": [], "nextBefore": null }));

        let treasury = |before: Option<i64>, limit: i64| {
            page(&conn, &LedgerQuery { treasury_only: true, before, limit, ..LedgerQuery::default() }).unwrap()
        };
        // Every salary moves the treasury (10%) and so does the treasury purchase.
        assert_eq!(ids(&treasury(None, 50)), vec![6, 5, 4, 3, 2, 1]);
        // A member purchase does not move the treasury.
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:m', 'purchase', 'codex', 60, -60, 0, 'apparel.top.x', '{}', 2)",
            [],
        )
        .unwrap();
        assert_eq!(ids(&treasury(None, 3)), vec![6, 5, 4]);
        assert_eq!(ids(&all(None, 1)), vec![7]);
        assert_eq!(ids(&member("codex", None, 50)), vec![7, 5, 3, 1]);
        let entries = treasury(None, 50);
        assert!(entries["entries"].as_array().unwrap().iter().all(|e| e["treasuryDelta"] != 0));
    }

    #[test]
    fn appended_events_carry_committed_rows_and_the_balances_after_them() {
        let mut conn = util::test_conn("world-ledger-event");
        assert_eq!(appended_event(&conn, &[]).unwrap(), None);
        let tx = conn.transaction().unwrap();
        let a = append(&tx, &salary_entry("salary:run_a:core", "codex", 3)).unwrap().unwrap();
        let b = append(&tx, &salary_entry("salary:run_a:docs", "claude", 1)).unwrap().unwrap();
        tx.commit().unwrap();
        // A later entry must not change the balances the earlier event reports.
        let later = append(&conn, &salary_entry("salary:run_b:core", "codex", 2)).unwrap().unwrap();
        let event = appended_event(&conn, &[b.clone(), a.clone(), a.clone()]).unwrap().unwrap();
        assert_eq!(event["type"], "LEDGER_APPENDED");
        assert_eq!(ids(&event), vec![1, 2], "oldest first, each once");
        assert_eq!(event["balances"], json!({ "treasury": 40, "members": { "claude": 90, "codex": 270 } }));
        assert!(event.get("acquired").is_none());
        let event = appended_event(&conn, std::slice::from_ref(&later)).unwrap().unwrap();
        assert_eq!(event["balances"], json!({ "treasury": 60, "members": { "claude": 90, "codex": 450 } }));

        // Rolled back: the note points at nothing, or at a later row with another key.
        let tx = conn.transaction().unwrap();
        let gone = append(&tx, &salary_entry("salary:run_c:core", "codex", 1)).unwrap().unwrap();
        tx.rollback().unwrap();
        assert_eq!(appended_event(&conn, std::slice::from_ref(&gone)).unwrap(), None);
        let reused = append(&conn, &salary_entry("salary:run_d:core", "codex", 1)).unwrap().unwrap();
        assert_eq!(reused.id, gone.id, "the rolled-back id was handed out again");
        assert_eq!(appended_event(&conn, std::slice::from_ref(&gone)).unwrap(), None);

        // A purchase brings the item it added.
        let purchase = NewEntry {
            entry_key: "purchase:req-abcdefgh".into(),
            agent_id: None,
            gross: 50,
            member_delta: 0,
            treasury_delta: -50,
            detail: Detail::Purchase { item_id: "furniture.desk", request_json: "{}" },
            created_at: 9,
        };
        let bought = append(&conn, &purchase).unwrap().unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_00000000000000aa', 'furniture.desk', 'treasury', ?, 9)",
            [bought.id],
        )
        .unwrap();
        let event = appended_event(&conn, &[bought]).unwrap().unwrap();
        assert_eq!(
            event["acquired"],
            json!([{ "id": "own_00000000000000aa", "itemId": "furniture.desk", "owner": "treasury", "acquiredAt": 9, "ledgerId": 5 }])
        );
        assert_eq!(event["entries"][0]["purchase"]["ownedId"], "own_00000000000000aa");
        // 30 + 10 + 20 + 10 in salaries, less the 50 the purchase took.
        assert_eq!(event["balances"]["treasury"], 20);
    }

    #[test]
    fn reward_and_bonus_entries_are_checked_at_start_up() {
        let conn = util::test_conn("world-ledger-reward-bonus");
        // Bonus (treasury +200) and two rewards (treasury and member:codex) with matching owned items.
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at)
             VALUES ('milestone:m1:bonus', 'bonus', NULL, 200, 0, 200, 'm1', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
             VALUES ('milestone:m2:reward:treasury', 'reward', NULL, 100, 0, 0, 'furniture.books', 'm2', 2)",
            [],
        )
        .unwrap();
        let reward_treasury_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES ('own_00000000000000a1', 'furniture.books', 'treasury', ?, 2)",
            [reward_treasury_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
             VALUES ('milestone:m2:reward:codex', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', 'm2', 3)",
            [],
        )
        .unwrap();
        let reward_codex_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES ('own_00000000000000a2', 'apparel.desk.duck-yellow', 'member:codex', ?, 3)",
            [reward_codex_id],
        )
        .unwrap();
        assert!(check_inventory(&conn).unwrap().is_empty());
        assert_eq!(reconcile(&conn).unwrap(), Reconciled::Consistent);

        // A reward with no owned item is reported.
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
             VALUES ('milestone:m3:reward:codex', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', 'm3', 4)",
            [],
        )
        .unwrap();
        let missing_id = conn.last_insert_rowid();
        assert_eq!(check_inventory(&conn).unwrap(), vec![format!("reward {missing_id} has 0 owned items")]);

        // An owned item attached to a bonus entry is an orphan.
        let conn2 = util::test_conn("world-ledger-bonus-item");
        conn2
            .execute(
                "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at)
                 VALUES ('milestone:m1:bonus', 'bonus', NULL, 200, 0, 200, 'm1', 1)",
                [],
            )
            .unwrap();
        let bonus_id = conn2.last_insert_rowid();
        conn2
            .execute(
                "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
                 VALUES ('own_00000000000000b1', 'furniture.books', 'treasury', ?, 1)",
                [bonus_id],
            )
            .unwrap();
        assert_eq!(check_inventory(&conn2).unwrap(), vec!["owned item own_00000000000000b1 has no purchase or reward entry".to_string()]);

        // A reward whose owned item has the wrong owner is reported.
        let conn3 = util::test_conn("world-ledger-reward-mismatch");
        conn3
            .execute(
                "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
                 VALUES ('milestone:m4:reward:codex', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', 'm4', 1)",
                [],
            )
            .unwrap();
        let mismatch_id = conn3.last_insert_rowid();
        conn3
            .execute(
                "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
                 VALUES ('own_00000000000000c1', 'apparel.desk.duck-yellow', 'treasury', ?, 1)",
                [mismatch_id],
            )
            .unwrap();
        assert_eq!(check_inventory(&conn3).unwrap(), vec![format!("reward {mismatch_id} and its owned item disagree on item or owner")]);
    }
}
