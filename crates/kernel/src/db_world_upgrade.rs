//! Schema version 9 upgrade for the small world:
//! - Quarantines broken child rows (owned items pointing to missing ledger rows, or equipment
//!   pointing to missing/quarantined owned items) into `world_quarantine` without touching the ledger.
//! - Rebuilds `world_ledger` (adds `bonus`/`reward` kinds and `pay_multiplier_pct`, `treasury_pct`,
//!   `milestone_id`), `world_owned_items`, and `member_equipment` (9 slots) in-place by copying to
//!   temp tables, dropping children before parents, creating the final tables with their final names,
//!   and copying rows back before creating the ledger triggers.
//! - Why no `ALTER TABLE ... RENAME`: with `PRAGMA foreign_keys = ON` inside `migrate()`'s
//!   transaction, `DROP TABLE world_ledger` fails while `world_owned_items` still references it, and
//!   foreign keys cannot be toggled inside a transaction. Dropping children first and recreating by
//!   final name keeps `foreign_keys = ON` throughout.
//! - Why failure leaves the database untouched: `migrate()` wraps the entire step in
//!   `BEGIN IMMEDIATE ... COMMIT` and rolls back on any error.

use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

const REBUILD: &str = include_str!("../sql/009_world_rebuild.sql");
const LAYOUT: &str = include_str!("../sql/009_world_layout.sql");
const QUARANTINE: &str = include_str!("../sql/009_world_quarantine.sql");

struct Snapshot {
    ledger: Vec<String>,
    owned: Vec<String>,
    equipment: Vec<String>,
    balances: Vec<String>,
    sequence: Option<i64>,
}

/// Step 9. Re-entrant: the rebuild runs only while the two tables still have their old shape.
pub(super) fn up(conn: &Connection) -> rusqlite::Result<()> {
    if needs_rebuild(conn)? {
        rebuild(conn)?;
    }
    conn.execute_batch(LAYOUT)?;
    super::ensure_column(conn, "member_profiles", "habit", "TEXT NOT NULL DEFAULT ''")?;
    super::ensure_column(conn, "member_profiles", "pinned_badge", "TEXT")?;
    Ok(())
}

fn refuse(text: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT), Some(format!("小世界存档升级：{text}")))
}

fn needs_rebuild(conn: &Connection) -> rusqlite::Result<bool> {
    let ledger_new = {
        let mut stmt = conn.prepare("PRAGMA table_info(world_ledger)")?;
        let has = stmt.query_map([], |r| r.get::<_, String>(1))?.flatten().any(|name| name == "pay_multiplier_pct");
        drop(stmt);
        has
    };
    let equipment_sql: Option<String> =
        conn.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'member_equipment'", [], |r| r.get(0)).optional()?;
    let equipment_new = equipment_sql.as_deref().is_some_and(|sql| sql.contains("'deskset'"));
    match (ledger_new, equipment_new) {
        (true, true) => Ok(false),
        (false, false) => Ok(true),
        _ => Err(refuse("world_ledger 与 member_equipment 只有一张是新结构，未升级".into())),
    }
}

fn collect_strings(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

fn take_snapshot(conn: &Connection) -> rusqlite::Result<Snapshot> {
    let ledger = collect_strings(
        conn,
        "SELECT quote(id) || ',' || quote(entry_key) || ',' || quote(kind) || ',' || quote(agent_id) || ',' ||
                quote(gross) || ',' || quote(member_delta) || ',' || quote(treasury_delta) || ',' || quote(run_id) || ',' ||
                quote(task_id) || ',' || quote(session_id) || ',' || quote(task_title) || ',' || quote(base_tier) || ',' ||
                quote(rework_count) || ',' || quote(final_tier) || ',' || quote(item_id) || ',' || quote(request_json) || ',' ||
                quote(created_at)
         FROM world_ledger ORDER BY id",
    )?;
    let owned = collect_strings(
        conn,
        "SELECT quote(id) || ',' || quote(item_id) || ',' || quote(owner) || ',' || quote(ledger_id) || ',' || quote(acquired_at)
         FROM world_owned_items ORDER BY ledger_id",
    )?;
    let equipment = collect_strings(
        conn,
        "SELECT quote(agent_id) || ',' || quote(slot) || ',' || quote(owned_id) || ',' || quote(equipped_at)
         FROM member_equipment ORDER BY agent_id, slot",
    )?;
    let balances = collect_strings(conn, "SELECT quote(account) || ',' || quote(balance) FROM world_balances ORDER BY account")?;
    let sequence = conn.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'world_ledger'", [], |r| r.get::<_, i64>(0)).optional()?;
    Ok(Snapshot { ledger, owned, equipment, balances, sequence })
}

fn rebuild(conn: &Connection) -> rusqlite::Result<()> {
    // 1. Refuse if any unknown object references the tables we are about to drop and recreate.
    let refs: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT type, name FROM sqlite_master
             WHERE sql IS NOT NULL
               AND name NOT IN ('world_ledger', 'world_owned_items', 'member_equipment',
                                'world_ledger_agent', 'world_ledger_run', 'world_owned_owner',
                                'world_ledger_no_update', 'world_ledger_no_delete',
                                'world_ledger_no_overwrite', 'world_ledger_post', 'world_quarantine')
               AND (sql LIKE '%world_ledger%' OR sql LIKE '%world_owned_items%' OR sql LIKE '%member_equipment%')
             ORDER BY type, name",
        )?;
        stmt.query_map([], |r| Ok(format!("{} {}", r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if !refs.is_empty() {
        return Err(refuse(format!("这些对象引用了要重建的表：{}，未升级", refs.join(", "))));
    }

    // 2. Quarantine broken child rows before taking the snapshot and rebuilding.
    conn.execute_batch(QUARANTINE)?;
    let (mut n_owned, mut n_equip) = (0_i64, 0_i64);
    {
        let mut stmt = conn.prepare("SELECT source_table, count(*) FROM world_quarantine GROUP BY source_table")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (table, count) = row?;
            match table.as_str() {
                "world_owned_items" => n_owned = count,
                "member_equipment" => n_equip = count,
                _ => {}
            }
        }
    }
    if n_owned > 0 || n_equip > 0 {
        crate::logging::warn(
            "DB",
            "小世界存档升级：已把引用不存在记录的物品和装备移进 world_quarantine",
            json!({ "world_owned_items": n_owned, "member_equipment": n_equip }),
        );
    }

    // 3. Snapshot before rebuild.
    let before = take_snapshot(conn)?;

    // 4. Rebuild world_ledger, world_owned_items, and member_equipment.
    conn.execute_batch(REBUILD)?;

    // 5. Restore sqlite_sequence for world_ledger if it existed before; drop the 0-row entry
    // SQLite creates on an empty INSERT ... SELECT when world_ledger had never been written to.
    match before.sequence {
        Some(seq) => {
            conn.execute(
                "INSERT INTO sqlite_sequence (name, seq)
                 SELECT 'world_ledger', 0 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'world_ledger')",
                [],
            )?;
            conn.execute("UPDATE sqlite_sequence SET seq = max(seq, ?1) WHERE name = 'world_ledger'", [seq])?;
        }
        None => {
            conn.execute("DELETE FROM sqlite_sequence WHERE name = 'world_ledger' AND seq = 0", [])?;
        }
    }

    // 6. Snapshot after rebuild and verify nothing moved.
    let after = take_snapshot(conn)?;
    if before.ledger != after.ledger {
        return Err(refuse("复制前后不一致：world_ledger".into()));
    }
    if before.owned != after.owned {
        return Err(refuse("复制前后不一致：world_owned_items".into()));
    }
    if before.equipment != after.equipment {
        return Err(refuse("复制前后不一致：member_equipment".into()));
    }
    if before.balances != after.balances {
        return Err(refuse("复制前后不一致：world_balances".into()));
    }
    if before.sequence != after.sequence {
        return Err(refuse("复制前后不一致：sqlite_sequence".into()));
    }
    let bad_defaults: i64 =
        conn.query_row("SELECT count(*) FROM world_ledger WHERE pay_multiplier_pct != 100 OR milestone_id IS NOT NULL", [], |r| r.get(0))?;
    if bad_defaults != 0 {
        return Err(refuse("复制前后不一致：world_ledger 新列默认值".into()));
    }
    let bad_treasury_pct: i64 =
        conn.query_row("SELECT count(*) FROM world_ledger WHERE kind = 'salary' AND treasury_pct != 10", [], |r| r.get(0))?;
    if bad_treasury_pct != 0 {
        return Err(refuse("复制前后不一致：world_ledger.treasury_pct".into()));
    }
    let fk_errors: usize = {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let tables: Vec<String> = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        tables.into_iter().filter(|t| matches!(t.as_str(), "world_ledger" | "world_owned_items" | "member_equipment")).count()
    };
    if fk_errors != 0 {
        return Err(refuse("复制前后不一致：外键检查失败".into()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "db_world_upgrade_tests.rs"]
mod tests;
