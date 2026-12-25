//! Milestones: what the office and its members have reached (`assets/world-milestones.json`, the
//! same list as `MILESTONES` in packages/shared/src/world.ts). A milestone gives a badge, some also
//! coins for the treasury or an item; nothing it gives changes how work is dispatched, planned or
//! reviewed.
//!
//! - Counted only from what is stored: salary entries (deliveries — never amounts, so a member's
//!   pay multiplier plays no part), purchases, placements, decor, rooms, profiles. The one count
//!   that is not stored, how many members are available, is passed in (`team`).
//! - Reached once: one row of `world_milestones` per milestone and member (`agent_id` `''` for the
//!   company), never deleted. Paid once: the bonus has the ledger key `milestone:<id>`, an item
//!   `milestone:<id>:item` or, one per member, `milestone:<id>:item:<agentId>`, and the ledger
//!   skips a key it already has. Row and money are written in one savepoint.
//! - An item is given once the built-in catalog has it: a milestone reached before that gives it at
//!   the next look. "One per member" means every member with a delivery, also later ones.
//! - `settle` runs inside the transaction of the change that may reach something (a payroll, a
//!   purchase, a layout change). It never fails that change: an error rolls back its own savepoint
//!   only, is logged, and the next look or the next kernel start catches up.
//! - `backfill` runs in the start-up check, only with a sound ledger, and marks what it finds
//!   `backfilled`: no `WORLD_MILESTONE` is sent for those.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::catalog::{self, Catalog};
use super::ledger::{self, Detail, NewEntry, TREASURY};
use super::{events, layout, purchase};
use crate::error::{ApiError, ApiResult};
use crate::{logging, repo, util};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// `MilestoneMetric`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Metric {
    Deliveries,
    CleanTier3,
    ReworkedDelivered,
    Purchases,
    Placements,
    Decor,
    Level,
    Team,
    Days,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Company,
    Member,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Reward {
    item_id: String,
    to: Scope,
}

/// `MilestoneDefinition`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    id: String,
    scope: Scope,
    metric: Metric,
    target: i64,
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "description")]
    _description: String,
    #[serde(default)]
    bonus: Option<i64>,
    #[serde(default)]
    reward: Option<Reward>,
}

fn definitions() -> &'static [Definition] {
    static LIST: OnceLock<Vec<Definition>> = OnceLock::new();
    LIST.get_or_init(|| {
        serde_json::from_str(include_str!("../../assets/world-milestones.json")).expect("world-milestones.json is compiled in")
    })
}

/// What just happened, which decides what is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// Salaries were written; the ledger is sound.
    Payroll,
    /// Something was bought; the ledger is sound.
    Purchase,
    /// Furniture or decor changed. Works while the ledger is corrupt, so it touches no money.
    Layout,
    /// This many members are available at the same time.
    Team(i64),
    /// The start-up check found the ledger sound; everything stored is looked at.
    Startup,
}

impl Moment {
    fn covers(self, metric: Metric) -> bool {
        match self {
            Moment::Payroll => matches!(metric, Metric::Deliveries | Metric::CleanTier3 | Metric::ReworkedDelivered | Metric::Days),
            Moment::Purchase => matches!(metric, Metric::Purchases | Metric::Level),
            Moment::Layout => matches!(metric, Metric::Placements | Metric::Decor),
            Moment::Team(_) => metric == Metric::Team,
            Moment::Startup => metric != Metric::Team,
        }
    }

    /// Whether items may be given: only when the ledger is known to be sound.
    fn gives_items(self) -> bool {
        matches!(self, Moment::Payroll | Moment::Startup)
    }
}

/// The time of one entry of `which`, `?1` of them skipped. A member's is a statement of its own: with
/// one condition for both ("no member given, or this one") SQLite reads the whole ledger for each.
fn nth_sql(which: &str, of_member: bool) -> String {
    let whose = if of_member { "agent_id = ?2 AND " } else { "" };
    format!("SELECT created_at FROM world_ledger WHERE {whose}{which} ORDER BY id LIMIT 1 OFFSET ?1")
}

/// When the company (`agent` `None`) or a member reached `target` of `metric`, or `None` while it
/// has not. For what the ledger holds, the time of the entry that reached it.
fn reached_at(conn: &Connection, metric: Metric, target: i64, agent: Option<&str>, moment: Moment, now: i64) -> ApiResult<Option<i64>> {
    let nth = |which: &str| -> ApiResult<Option<i64>> {
        let sql = nth_sql(which, agent.is_some());
        let skip = target - 1;
        let row = match agent {
            Some(agent) => conn.query_row(&sql, params![skip, agent], |r| r.get(0)),
            None => conn.query_row(&sql, params![skip], |r| r.get(0)),
        };
        Ok(row.optional()?)
    };
    let one = |sql: &str| -> ApiResult<Option<i64>> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    match metric {
        Metric::Deliveries => nth("kind = 'salary'"),
        Metric::CleanTier3 => nth("kind = 'salary' AND base_tier = 3 AND rework_count = 0"),
        Metric::ReworkedDelivered => nth("kind = 'salary' AND rework_count > 0"),
        Metric::Purchases => nth("kind = 'purchase'"),
        Metric::Placements => one("SELECT min(placed_at) FROM world_placements"),
        Metric::Decor => one("SELECT min(chosen_at) FROM world_decor_choice"),
        Metric::Level => {
            if (layout::level(conn)? as i64) < target {
                return Ok(None);
            }
            let room = layout::ROOM_CHAIN[target as usize - 1];
            Ok(conn.query_row("SELECT min(acquired_at) FROM world_owned_items WHERE owner = ? AND item_id = ?", [TREASURY, room], |r| {
                r.get(0)
            })?)
        }
        Metric::Team => Ok(matches!(moment, Moment::Team(available) if available >= target).then_some(now)),
        Metric::Days => {
            let joined: Option<i64> =
                conn.query_row("SELECT created_at FROM member_profiles WHERE agent_id = ?", [agent], |r| r.get(0)).optional()?;
            Ok(joined.map(|at| at.saturating_add(target * DAY_MS)).filter(|at| *at <= now))
        }
    }
}

/// Members with at least one delivery.
fn delivering_members(conn: &Connection) -> ApiResult<BTreeSet<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT agent_id FROM world_ledger WHERE kind = 'salary'")?;
    Ok(stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

fn members_with_a_profile(conn: &Connection) -> ApiResult<Vec<String>> {
    let mut stmt = conn.prepare("SELECT agent_id FROM member_profiles ORDER BY agent_id")?;
    Ok(stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

/// What one look wrote: ledger entries (bonuses and items) and milestones, as (id, agent id or `''`).
#[derive(Debug, Default)]
struct Written {
    entries: Vec<events::Appended>,
    milestones: Vec<(String, String)>,
}

/// Looks at everything `moment` covers and writes what was reached and not yet stored, with what it
/// pays, and the items still owed. Runs in the caller's transaction.
fn look(conn: &Connection, catalog: &Catalog, moment: Moment, now: i64) -> ApiResult<Written> {
    let mut written = Written::default();
    let mut stored: HashSet<(String, String)> = {
        let mut stmt = conn.prepare("SELECT milestone_id, agent_id FROM world_milestones")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let covered = || definitions().iter().filter(|d| moment.covers(d.metric));
    let delivering = if moment.gives_items() { delivering_members(conn)? } else { BTreeSet::new() };
    let mut members: BTreeSet<String> = delivering.clone();
    if covered().any(|d| d.scope == Scope::Member) {
        members.extend(members_with_a_profile(conn)?);
    }
    for definition in covered() {
        let who: Vec<Option<&str>> = match definition.scope {
            Scope::Company => vec![None],
            Scope::Member => members.iter().map(|agent| Some(agent.as_str())).collect(),
        };
        for agent in who {
            let key = (definition.id.clone(), agent.unwrap_or_default().to_string());
            if stored.contains(&key) {
                continue;
            }
            let Some(at) = reached_at(conn, definition.metric, definition.target, agent, moment, now)? else {
                continue;
            };
            conn.execute(
                "INSERT INTO world_milestones (milestone_id, agent_id, achieved_at, backfilled) VALUES (?, ?, ?, ?)",
                params![key.0, key.1, at, moment == Moment::Startup],
            )?;
            if let Some(bonus) = definition.bonus {
                let entry = NewEntry {
                    entry_key: format!("milestone:{}", definition.id),
                    agent_id: None,
                    gross: bonus,
                    member_delta: 0,
                    treasury_delta: bonus,
                    detail: Detail::Bonus { milestone_id: &definition.id },
                    created_at: now,
                };
                written.entries.extend(ledger::append(conn, &entry)?);
            }
            stored.insert(key.clone());
            written.milestones.push(key);
        }
    }
    if moment.gives_items() {
        for definition in definitions() {
            let Some(reward) = definition.reward.as_ref().filter(|_| stored.contains(&(definition.id.clone(), String::new()))) else {
                continue;
            };
            match reward.to {
                Scope::Company => written.entries.extend(give(conn, catalog, &definition.id, &reward.item_id, None, now)?),
                Scope::Member => {
                    for agent in &delivering {
                        written.entries.extend(give(conn, catalog, &definition.id, &reward.item_id, Some(agent), now)?);
                    }
                }
            }
        }
    }
    Ok(written)
}

/// Gives the reward item of `milestone` to `agent` (or the treasury) unless it was given before or
/// the catalog does not have it as a reward (yet).
fn give(
    conn: &Connection,
    catalog: &Catalog,
    milestone: &str,
    item_id: &str,
    agent: Option<&str>,
    now: i64,
) -> ApiResult<Option<events::Appended>> {
    let Some(item) = catalog.item(item_id).filter(|item| item.is_reward()) else {
        return Ok(None);
    };
    let entry = NewEntry {
        entry_key: agent.map_or_else(|| format!("milestone:{milestone}:item"), |agent| format!("milestone:{milestone}:item:{agent}")),
        agent_id: agent,
        gross: item.price,
        member_delta: 0,
        treasury_delta: 0,
        detail: Detail::Reward { milestone_id: milestone, item_id: &item.id },
        created_at: now,
    };
    let Some(appended) = ledger::append(conn, &entry)? else {
        return Ok(None);
    };
    purchase::store_owned(conn, &item.id, &agent.map_or_else(|| TREASURY.to_string(), ledger::member_account), appended.id, now)?;
    Ok(Some(appended))
}

/// `look` in a savepoint of its own: all of it or nothing, and the caller's work stays untouched.
fn look_in_savepoint(conn: &Connection, catalog: &Catalog, moment: Moment, now: i64) -> ApiResult<Written> {
    conn.execute_batch("SAVEPOINT world_milestones")?;
    let result = look(conn, catalog, moment, now).and_then(|written| {
        conn.execute_batch("RELEASE world_milestones")?;
        Ok(written)
    });
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK TO world_milestones; RELEASE world_milestones");
    }
    result
}

/// Writes what `moment` reached, in the caller's transaction, and notes it for the events that go
/// out once that is committed. Never fails the caller.
pub fn settle(conn: &Connection, moment: Moment) {
    settle_from(conn, catalog::builtin(), moment, util::now_ms());
}

fn settle_from(conn: &Connection, catalog: &Catalog, moment: Moment, now: i64) {
    match look_in_savepoint(conn, catalog, moment, now) {
        Ok(written) => {
            for entry in &written.entries {
                events::note_appended(entry.id, &entry.entry_key);
            }
            // What the start-up check finds shows as a badge only.
            if moment != Moment::Startup {
                events::note_milestones(written.milestones);
            } else if !written.milestones.is_empty() {
                logging::info("WORLD", "已补记里程碑", json!({ "count": written.milestones.len(), "entries": written.entries.len() }));
            }
        }
        Err(error) => logging::warn("WORLD", "记录里程碑失败，已撤回，下次会再补上", json!({ "error": error.message })),
    }
}

/// `settle` for the number of available members, in a transaction of its own.
pub fn settle_team(conn: &mut Connection, available: i64) -> ApiResult<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    settle(&tx, Moment::Team(available));
    tx.commit()?;
    Ok(())
}

/// The smallest team that reaches a milestone; below it nobody needs to look.
pub fn smallest_team() -> i64 {
    definitions().iter().filter(|d| d.metric == Metric::Team).map(|d| d.target).min().unwrap_or(i64::MAX)
}

/// `WorldMilestone[]`: every one, oldest first, or only `keys` (those that exist).
fn milestones_json(conn: &Connection, keys: Option<&[(String, String)]>) -> ApiResult<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT m.milestone_id, m.agent_id, m.achieved_at, m.backfilled, coalesce(l.gross, 0)
         FROM world_milestones m LEFT JOIN world_ledger l ON l.kind = 'bonus' AND m.agent_id = '' AND l.entry_key = 'milestone:' || m.milestone_id
         ORDER BY m.achieved_at, m.rowid",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, bool>(3)?, r.get::<_, i64>(4)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, agent, at, backfilled, bonus) = row?;
        if keys.is_some_and(|keys| !keys.iter().any(|(k, a)| *k == id && *a == agent)) {
            continue;
        }
        let agent = if agent.is_empty() { Value::Null } else { Value::String(agent) };
        out.push(json!({ "id": id, "agentId": agent, "achievedAt": at, "backfilled": backfilled, "bonus": bonus }));
    }
    Ok(out)
}

/// Whether `id` is a milestone a member can reach, so a badge a member can wear.
pub fn is_member_badge(id: &str) -> bool {
    definitions().iter().any(|d| d.scope == Scope::Member && d.id == id)
}

/// Whether `agent` has reached milestone `id`.
pub fn reached(conn: &Connection, id: &str, agent: &str) -> ApiResult<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM world_milestones WHERE milestone_id = ? AND agent_id = ?", [id, agent], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Where the milestones the user has seen are kept: one `app_settings` row, a list of `{ id, agentId }`.
const SEEN_KEY: &str = "world:milestones-seen:v1";
/// The most milestones one request may name.
const SEEN_MAX: usize = 5000;

/// `WorldSnapshot.milestonesSeen`: null while nobody has ever looked. A row that cannot be read counts as that.
fn seen(conn: &Connection) -> ApiResult<Value> {
    Ok(match repo::read_setting(conn, SEEN_KEY)? {
        Some(Some(list @ Value::Array(_))) => list,
        _ => Value::Null,
    })
}

/// `PUT /api/world/milestones/seen`: adds the milestones named in `body` (`MarkMilestonesSeenRequest`)
/// to the seen ones; one that was not reached is left out. An empty list is a look at an office
/// without news. Nothing is ever unseen. Returns `milestonesSeen`.
pub fn mark_seen(conn: &mut Connection, body: &Value) -> ApiResult<Value> {
    let invalid = |message: &str| ApiError::bad_request(message, "INVALID_MILESTONES_SEEN");
    let Some(named) = body["milestones"].as_array() else {
        return Err(invalid("缺少看过的里程碑"));
    };
    if named.len() > SEEN_MAX {
        return Err(invalid("一次最多标记 5000 个里程碑"));
    }
    let mut keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut read = |list: &[Value]| {
        list.iter().all(|m| {
            let agent = match &m["agentId"] {
                Value::Null => "",
                Value::String(agent) if !agent.is_empty() => agent,
                _ => return false,
            };
            let Some(id) = m["id"].as_str() else {
                return false;
            };
            keys.insert((id.to_string(), agent.to_string()));
            true
        })
    };
    if !read(named) {
        return Err(invalid("里程碑写法无效"));
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let before = seen(&tx)?;
    // A damaged entry of the stored row is dropped with the rewrite.
    for old in before.as_array().into_iter().flatten() {
        read(std::slice::from_ref(old));
    }
    let list: Vec<Value> = milestones_json(&tx, Some(&keys.into_iter().collect::<Vec<_>>()))?
        .into_iter()
        .map(|m| json!({ "id": m["id"], "agentId": m["agentId"] }))
        .collect();
    let after = Value::Array(list);
    if after != before {
        repo::write_setting(&tx, SEEN_KEY, &after)?;
    }
    tx.commit()?;
    Ok(after)
}

/// `WORLD_MILESTONE` for the noted milestones that are stored (a rolled-back note is not), or `None`.
pub fn event(conn: &Connection, keys: &[(String, String)]) -> ApiResult<Option<Value>> {
    let milestones = if keys.is_empty() { Vec::new() } else { milestones_json(conn, Some(keys))? };
    Ok((!milestones.is_empty()).then(|| json!({ "type": "WORLD_MILESTONE", "milestones": milestones })))
}

/// The milestone part of `WorldSnapshot`: `milestones`, `memberStats` and `milestonesSeen`.
pub fn snapshot_fields(conn: &Connection) -> ApiResult<Map<String, Value>> {
    let milestones = milestones_json(conn, None)?;
    let mut stats: BTreeMap<String, Value> = BTreeMap::new();
    let empty = || json!({ "deliveries": 0, "cleanTier3": 0, "reworkedDelivered": 0, "firstPaidAt": null, "joinedAt": null, "badges": [] });
    let mut stmt = conn.prepare(
        "SELECT agent_id, count(*), coalesce(sum(base_tier = 3 AND rework_count = 0), 0), coalesce(sum(rework_count > 0), 0), min(created_at)
         FROM world_ledger WHERE kind = 'salary' GROUP BY agent_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?))
    })?;
    for row in rows {
        let (agent, deliveries, clean, reworked, first) = row?;
        let member = stats.entry(agent).or_insert_with(empty);
        member["deliveries"] = json!(deliveries);
        member["cleanTier3"] = json!(clean);
        member["reworkedDelivered"] = json!(reworked);
        member["firstPaidAt"] = json!(first);
    }
    let mut stmt = conn.prepare("SELECT agent_id, created_at FROM member_profiles")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (agent, joined) = row?;
        stats.entry(agent).or_insert_with(empty)["joinedAt"] = json!(joined);
    }
    for milestone in &milestones {
        let Some(agent) = milestone["agentId"].as_str() else {
            continue;
        };
        if let Some(badges) = stats.entry(agent.to_string()).or_insert_with(empty)["badges"].as_array_mut() {
            badges.push(milestone["id"].clone());
        }
    }
    let mut fields = Map::new();
    fields.insert("milestones".into(), Value::Array(milestones));
    fields.insert("memberStats".into(), json!(stats));
    fields.insert("milestonesSeen".into(), seen(conn)?);
    Ok(fields)
}

#[cfg(test)]
#[path = "milestones_tests.rs"]
mod tests;
