//! The organization in `history.db`: the version 10 step, reading it, and replacing it as a whole.
//!
//! One revision covers everything. It starts at 1; a write that names another revision is refused,
//! also when it would change nothing; a write that changes nothing keeps the revision and every
//! time. A write changes all four tables, and the badge shapes that go with them, in one transaction
//! or none.

use std::collections::HashMap;

use rusqlite::{Connection, Row, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::badge_shape::{self, Shapes};
use super::model::{self, Department, Draft, Member, Position, Problem, Rules};
use super::switched_off;
use crate::util;

const SCHEMA: &str = include_str!("../../sql/010_org.sql");
const PRESETS: &str = include_str!("../../sql/010_org_presets.sql");

/// Step 10. Re-entrant: the presets are added only together with the settings row, so running the
/// step again never brings back a preset the user deleted or undoes an edit.
pub fn up(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)?;
    let now = util::now_ms();
    if conn.execute("INSERT OR IGNORE INTO org_settings (id, updated_at) VALUES (1, ?1)", [now])? == 1 {
        conn.execute(PRESETS, [now])?;
    }
    Ok(())
}

/// When a stored row was added and last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub created_at: i64,
    pub updated_at: i64,
}

/// The stored organization. `times` are keyed by the id of the position, department or member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Org {
    pub revision: i64,
    pub updated_at: i64,
    pub draft: Draft,
    pub position_times: HashMap<String, Times>,
    pub department_times: HashMap<String, Times>,
    pub member_times: HashMap<String, Times>,
    /// The number of the shape on each position's badge.
    pub badge_shapes: Shapes,
}

#[derive(Debug)]
pub enum OrgError {
    /// The content breaks rules (400 `INVALID_ORG` with the fields' paths); never empty.
    Invalid(Vec<Problem>),
    /// Somebody else changed it since `revision` was read (409 `REVISION_CONFLICT`).
    RevisionConflict,
    /// Positions cannot be enforced now (409 `ORG_NOT_READY` with the findings).
    NotReady {
        message: &'static str,
        diagnostics: Vec<Value>,
    },
    /// The salary multiplier of a stored position would change without the user's yes to that row, or
    /// from another one than is stored (409 `ORG_PAY_NOT_CONFIRMED` with the real differences).
    PayNotConfirmed(Vec<Value>),
    Sql(rusqlite::Error),
}

impl From<rusqlite::Error> for OrgError {
    fn from(error: rusqlite::Error) -> Self {
        OrgError::Sql(error)
    }
}

/// A JSON column; one that does not parse (only after an edit by hand) is an error, never a default.
fn json_column<T: DeserializeOwned>(row: &Row, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|e| rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e)))
}

fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("plain data")
}

/// The rows of a table in stored order, and their times by id.
type Timed<T> = (Vec<T>, HashMap<String, Times>);

/// All rows of `sql`, whose columns 0 to 2 are the id, `created_at` and `updated_at`.
fn rows<T>(conn: &Connection, sql: &str, read: impl Fn(&Row) -> rusqlite::Result<T>) -> rusqlite::Result<Timed<T>> {
    let mut stmt = conn.prepare(sql)?;
    let mut found = stmt.query([])?;
    let (mut list, mut times) = (Vec::new(), HashMap::new());
    while let Some(row) = found.next()? {
        list.push(read(row)?);
        times.insert(row.get(0)?, Times { created_at: row.get(1)?, updated_at: row.get(2)? });
    }
    Ok((list, times))
}

pub(super) fn positions(conn: &Connection) -> rusqlite::Result<Timed<Position>> {
    rows(
        conn,
        "SELECT id, created_at, updated_at, name, rank, badge, grants_json, duties_json, pay_multiplier_pct, sort_order
         FROM org_positions ORDER BY sort_order, id",
        |r| {
            Ok(Position {
                id: r.get(0)?,
                name: r.get(3)?,
                rank: r.get(4)?,
                badge: r.get(5)?,
                grants: json_column(r, 6)?,
                duties: json_column(r, 7)?,
                pay_multiplier_pct: r.get(8)?,
                sort_order: r.get(9)?,
            })
        },
    )
}

pub(super) fn departments(conn: &Connection) -> rusqlite::Result<Timed<Department>> {
    rows(conn, "SELECT id, created_at, updated_at, name, sort_order FROM org_departments ORDER BY sort_order, id", |r| {
        Ok(Department { id: r.get(0)?, name: r.get(3)?, sort_order: r.get(4)? })
    })
}

pub(super) fn members(conn: &Connection) -> rusqlite::Result<Timed<Member>> {
    rows(
        conn,
        "SELECT agent_id, created_at, updated_at, position_id, department_id, reports_to, personal_duty, limits_json
         FROM org_members ORDER BY agent_id",
        |r| {
            Ok(Member {
                agent_id: r.get(0)?,
                position_id: r.get(3)?,
                department_id: r.get(4)?,
                reports_to: r.get(5)?,
                personal_duty: r.get(6)?,
                limits: json_column(r, 7)?,
            })
        },
    )
}

/// The stored organization, in the order `Draft::check` leaves.
pub fn load(conn: &Connection) -> rusqlite::Result<Org> {
    let (enforced, rules, revision, updated_at) = conn.query_row(
        "SELECT enforced, rule_subtree_dispatch, rule_reviewer_outranks, revision, updated_at FROM org_settings WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, Rules { subtree_dispatch: r.get(1)?, reviewer_outranks: r.get(2)? }, r.get(3)?, r.get(4)?)),
    )?;
    let (positions, position_times) = positions(conn)?;
    let (departments, department_times) = departments(conn)?;
    let (members, member_times) = members(conn)?;
    let badge_shapes = badge_shape::assign(&badge_shape::stored(conn)?, positions.iter().map(|p| p.id.as_str()));
    let draft = Draft { enforced, rules, positions, departments, members };
    Ok(Org { revision, updated_at, draft, position_times, department_times, member_times, badge_shapes })
}

/// The statement that makes the table of the switch.
pub(super) fn settings_table() -> &'static str {
    let from = SCHEMA.find("CREATE TABLE IF NOT EXISTS org_settings").expect("in the schema");
    let statement = &SCHEMA[from..];
    &statement[..statement.find("\n);").expect("its end") + 3]
}

/// The time a row was added, and `now` as its last change unless `same` (it is stored unchanged).
fn times(known: Option<&Times>, same: bool, now: i64) -> Times {
    match known {
        Some(times) if same => *times,
        Some(times) => Times { created_at: times.created_at, updated_at: now },
        None => Times { created_at: now, updated_at: now },
    }
}

/// Replaces the whole organization with `draft`, which must have been read at `revision`. Returns
/// what is stored now and whether anything changed.
///
/// `allow` sees what is stored and what would replace it, both checked and in stored order, in the
/// same transaction; its refusal changes nothing. Whether `enforced` may be switched on (ruling Q4)
/// is decided there.
pub fn replace(
    conn: &mut Connection,
    revision: i64,
    mut draft: Draft,
    allow: impl FnOnce(&Draft, &Draft) -> Result<(), OrgError>,
) -> Result<(Org, bool), OrgError> {
    draft.check().map_err(|problem| OrgError::Invalid(vec![problem]))?;
    replace_with(conn, revision, |old| allow(old, &draft).map(|()| draft))
}

/// As `replace`, with what to store worked out from what is stored at `revision`, in the same
/// transaction. `next` returns it checked and in stored order.
pub fn replace_with(
    conn: &mut Connection,
    revision: i64,
    next: impl FnOnce(&Draft) -> Result<Draft, OrgError>,
) -> Result<(Org, bool), OrgError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let old = load(&tx)?;
    if old.revision != revision {
        return Err(OrgError::RevisionConflict);
    }
    let draft = next(&old.draft)?;
    if old.draft == draft {
        return Ok((old, false));
    }
    let now = util::now_ms();
    // Members first: they refer to the other two tables.
    tx.execute("DELETE FROM org_members", [])?;
    tx.execute("DELETE FROM org_positions", [])?;
    tx.execute("DELETE FROM org_departments", [])?;
    for p in &draft.positions {
        let t = times(old.position_times.get(&p.id), old.draft.positions.contains(p), now);
        tx.execute(
            "INSERT INTO org_positions (id, name, rank, badge, grants_json, duties_json, pay_multiplier_pct, sort_order, is_preset, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                p.id,
                p.name,
                p.rank,
                p.badge,
                to_json(&p.grants),
                to_json(&p.duties),
                p.pay_multiplier_pct,
                p.sort_order,
                model::is_preset(&p.id),
                t.created_at,
                t.updated_at
            ],
        )?;
    }
    for d in &draft.departments {
        let t = times(old.department_times.get(&d.id), old.draft.departments.contains(d), now);
        tx.execute(
            "INSERT INTO org_departments (id, name, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![d.id, d.name, d.sort_order, t.created_at, t.updated_at],
        )?;
    }
    for m in &draft.members {
        let t = times(old.member_times.get(&m.agent_id), old.draft.members.contains(m), now);
        tx.execute(
            "INSERT INTO org_members (agent_id, position_id, department_id, reports_to, personal_duty, limits_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                m.agent_id,
                m.position_id,
                m.department_id,
                m.reports_to,
                m.personal_duty,
                to_json(&m.limits),
                t.created_at,
                t.updated_at
            ],
        )?;
    }
    tx.execute(
        "UPDATE org_settings SET enforced = ?1, rule_subtree_dispatch = ?2, rule_reviewer_outranks = ?3, revision = revision + 1, updated_at = ?4
         WHERE id = 1",
        params![draft.enforced, draft.rules.subtree_dispatch, draft.rules.reviewer_outranks, now],
    )?;
    // From what the last reader saw, so a position without a number written down keeps the one shown.
    badge_shape::write(&tx, &badge_shape::assign(&old.badge_shapes, draft.positions.iter().map(|p| p.id.as_str())))?;
    if draft.enforced && !old.draft.enforced {
        switched_off::forget(&tx)?;
    }
    let new = load(&tx)?;
    if new.draft.enforced != draft.enforced {
        // Something in the file kept the switch as it was: nothing of this is a success.
        return Err(OrgError::Sql(rusqlite::Error::StatementChangedRows(0)));
    }
    tx.commit()?;
    Ok((new, true))
}
