//! What the user is told when the stored organization cannot be read (only after an edit by hand or
//! damage), and the way out of its limits. While they are on, nobody may lead, plan or use a listed thing
//! then: what cannot be read is no permission. Nothing here lifts that by itself; the limits go off when
//! the user says so, and only the switch is written. The damaged rows stay as they are.

use std::cell::Cell;

use axum::http::StatusCode;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::de::DeserializeOwned;

use super::duty_block::clean;
use super::model::{self, Duties, Grants, Limits};
use super::store::{self, Org, OrgError};
use crate::error::{ApiError, ApiResult};
use crate::util;

/// 409 of everything that needs the organization and cannot read it.
pub const CODE: &str = "ORG_UNREADABLE";
/// What a session is told.
pub const REFUSED: &str = "组织架构的数据读不出来，所以没有放行。在“设置 → 团队 → 组织架构”里能看到坏在哪里，也能关掉限制。";
/// 409 of the same when the data was not reached this time, which says nothing about the data.
pub const NOT_READ_CODE: &str = "ORG_NOT_READ";
/// What a session is told then. Nothing is allowed either.
pub const NOT_READ: &str = "组织架构的数据这一刻没有读到（数据库正忙，或者暂时打不开），所以先没有放行。请过一会儿再试。";
/// 409 of [`switch_off`] alone.
pub const NOT_WRITTEN_CODE: &str = "ORG_NOT_SWITCHED_OFF";
const NOT_WRITTEN: &str = "限制还没有关掉：数据库文件现在写不进去。请看看磁盘是不是满了、坏了，或者这个文件不允许写入，处理好再点一次。";
/// The row that says the user switched the limits off while `org_settings` could not be written.
const OFF_KEY: &str = "org:limits-off:v1";
/// How many places are named; the rest is counted.
const NAMED: usize = 5;

/// So many reads in a row that the disk did not answer are no bad moment any more: the data counts as unreadable,
/// which the user is told and which offers him the way out. A lock never counts: the data behind it is whole.
const DISK_TRIES: u32 = 3;

thread_local! {
    /// Reads in a row the disk did not answer. All of a kernel's questions run on its one database thread.
    static DISK_FAILED: Cell<u32> = const { Cell::new(0) };
}

/// Why the data was not reached at all. Anything else was read and is damaged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Missed {
    /// Another connection has it locked, or the question was broken off: another try may well succeed.
    Busy,
    /// The file cannot be opened or read.
    Disk,
}

/// The error of a question to the organization, in the user's words. The cause goes to the log only.
pub fn refused(error: rusqlite::Error) -> ApiError {
    let gone = match missed(&error) {
        Some(Missed::Busy) => false,
        Some(Missed::Disk) => DISK_FAILED.with(|failed| {
            failed.set(failed.get().saturating_add(1));
            failed.get() >= DISK_TRIES
        }),
        None => true,
    };
    let (told, code) = if gone { (REFUSED, CODE) } else { (NOT_READ, NOT_READ_CODE) };
    let mut error = ApiError::from(error).retold(told, code);
    error.status = StatusCode::CONFLICT;
    error
}

/// The whole organization was read: what the disk did before is over.
pub(super) fn was_read() {
    DISK_FAILED.with(|failed| failed.set(0));
}

/// Whether the question may be asked again soon, as nothing is known of the data.
pub fn is_passing(error: &ApiError) -> bool {
    error.code == Some(NOT_READ_CODE)
}

fn missed(error: &rusqlite::Error) -> Option<Missed> {
    use rusqlite::ErrorCode::*;
    match error.sqlite_error_code()? {
        DatabaseBusy | DatabaseLocked | OperationInterrupted | OutOfMemory | FileLockingProtocolFailed => Some(Missed::Busy),
        SystemIoFailure | CannotOpen | PermissionDenied => Some(Missed::Disk),
        _ => None,
    }
}

/// Whether limits hold now. Where the switch cannot be read, what the user said of it last ([`switch_off`]) counts,
/// and without that nobody can say it is off: the error. Not while the database is busy: the switch is there.
pub(super) fn limits_hold(conn: &Connection) -> rusqlite::Result<bool> {
    let switch = conn.query_row("SELECT enforced FROM org_settings WHERE id = 1", [], |r| r.get(0));
    match switch {
        Err(error) if missed(&error) != Some(Missed::Busy) && said_off(conn) => Ok(false),
        switch => switch,
    }
}

/// Whether the user switched the limits off when the switch itself could not be written.
fn said_off(conn: &Connection) -> bool {
    conn.query_row("SELECT count(*) FROM app_settings WHERE key = ?1", [OFF_KEY], |r| r.get::<_, i64>(0)).is_ok_and(|rows| rows > 0)
}

/// From here on the switch says it itself.
pub(super) fn forget_off(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM app_settings WHERE key = ?1", [OFF_KEY]).map(drop)
}

/// The stored organization, or 409 with what is damaged and, in `limits`, whether it holds everybody up
/// now (`on`) or not (`off`).
pub fn load(conn: &Connection, enforceable: bool) -> ApiResult<Org> {
    let org = store::load(conn).inspect(|_| was_read());
    org.map_err(|error| {
        let disk = missed(&error) == Some(Missed::Disk);
        let mut told = refused(error);
        if is_passing(&told) {
            return told;
        }
        let what =
            if disk { "一连几次都没能从磁盘上读到，可能是磁盘或数据库文件坏了".into() } else { damage(conn) };
        told.message = format!("组织架构的数据读不出来：{what}。");
        // A switch that cannot be read counts as on, as it does for whoever asks for permission.
        let on = limits_hold(conn).unwrap_or(true);
        told.with("limits", if on && enforceable { "on" } else { "off" })
    })
}

/// A write that failed because the organization cannot be read says so as [`load`] does.
pub fn explained<T>(conn: &Connection, enforceable: bool, done: Result<T, OrgError>) -> ApiResult<Result<T, OrgError>> {
    if matches!(done, Err(OrgError::Sql(_))) {
        load(conn, enforceable)?;
    }
    Ok(done)
}

/// The places that do not parse, named as the page names them.
fn damage(conn: &Connection) -> String {
    let settings = conn.query_row("SELECT count(*) FROM org_settings WHERE id = 1", [], |r| r.get::<_, i64>(0));
    let mut places = Vec::new();
    if settings.is_ok_and(|rows| rows == 0) {
        places.push("总开关和规则的那一行不见了".to_string());
    }
    // A table that cannot be asked at all leaves the list as it is.
    let _ = broken::<Grants>(conn, "SELECT name, grants_json FROM org_positions ORDER BY sort_order, id", "职位", "权限", &mut places);
    let _ = broken::<Duties>(conn, "SELECT name, duties_json FROM org_positions ORDER BY sort_order, id", "职位", "职责", &mut places);
    let _ = broken::<Limits>(conn, "SELECT agent_id, limits_json FROM org_members ORDER BY agent_id", "成员", "个人限制", &mut places);
    match places.len() {
        0 => "数据库里存组织架构的部分出错了".into(),
        n if n > NAMED => format!("{}，等 {n} 处", places[..NAMED].join("；")),
        _ => places.join("；"),
    }
}

fn broken<T: DeserializeOwned>(conn: &Connection, sql: &str, kind: &str, part: &str, places: &mut Vec<String>) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !row.get::<_, String>(1).is_ok_and(|text| serde_json::from_str::<T>(&text).is_ok()) {
            let name = row.get::<_, String>(0).unwrap_or_default();
            places.push(format!("{kind}“{}”的{part}读不懂", clean(&name, model::POSITION_NAME.1)));
        }
    }
    Ok(())
}

/// The user's way out: the limits go off although the organization cannot be read, or cannot be saved as it
/// is because the position of a member is not there. Any other is switched off as every other change is
/// made, with its revision. Only a database that is busy, which passes, or takes no writing at all is in the way:
/// with the switch itself out of reach, that the user said so is written down beside it ([`limits_hold`]).
pub fn switch_off(conn: &mut Connection) -> ApiResult<()> {
    let busy = |error: &rusqlite::Error| missed(error) == Some(Missed::Busy);
    let tx = match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
        Err(error) if busy(&error) => return Err(refused(error)),
        tx => tx.map_err(not_written)?,
    };
    match store::load(&tx) {
        Ok(org) if !org.draft.members.iter().any(|m| org.draft.is_lost(m)) => {
            was_read();
            let why = "组织架构现在读得出来，也没有人的职位找不到，这次没有改动。请刷新后在页面里开关限制。";
            return Err(ApiError::conflict(why, Some("REVISION_CONFLICT")));
        }
        // Another try will tell; nothing is written over what may be whole.
        Err(error) if busy(&error) => return Err(refused(error)),
        _ => (),
    }
    match write_off(&tx).and_then(|()| tx.commit()) {
        Err(error) if busy(&error) => Err(refused(error)),
        Err(_) => {
            let sql = "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, 'true', ?2)";
            conn.execute(sql, params![OFF_KEY, util::now_ms()]).map(drop).map_err(not_written)
        }
        Ok(()) => Ok(()),
    }
}

fn write_off(tx: &Connection) -> rusqlite::Result<()> {
    let now = util::now_ms();
    if tx.execute("UPDATE org_settings SET enforced = 0, revision = revision + 1, updated_at = ?1 WHERE id = 1", [now])? == 0 {
        // The revision that was lost is not known; the time is above any that was reached by saving.
        tx.execute("INSERT INTO org_settings (id, enforced, revision, updated_at) VALUES (1, 0, ?1, ?1)", [now])?;
    }
    forget_off(tx)
}

/// The database takes nothing at all, so no work could be stored either.
fn not_written(error: rusqlite::Error) -> ApiError {
    let mut error = ApiError::from(error).retold(NOT_WRITTEN, NOT_WRITTEN_CODE);
    error.status = StatusCode::CONFLICT;
    error
}
