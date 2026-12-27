//! What the user is told when the stored organization cannot be read (only after an edit by hand or
//! damage), and the way out of its limits. While they are on, nobody may lead, plan or use a listed thing
//! then: what cannot be read is no permission. Nothing here lifts that by itself; the limits go off when
//! the user says so, and only the switch is written. The damaged rows stay as they are.

use rusqlite::{Connection, TransactionBehavior};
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
/// How many places are named; the rest is counted.
const NAMED: usize = 5;

/// The error of a question to the organization, in the user's words. The cause goes to the log only.
pub fn refused(error: rusqlite::Error) -> ApiError {
    let (told, code) = if missed(&error) { (NOT_READ, NOT_READ_CODE) } else { (REFUSED, CODE) };
    let mut error = ApiError::from(error).retold(told, code);
    error.status = axum::http::StatusCode::CONFLICT;
    error
}

/// Whether the data was not reached at all, so that another try may well succeed: the database is locked, or
/// its file cannot be opened or read now. Anything else was read and is damaged.
fn missed(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::*;
    error.sqlite_error_code().is_some_and(|code| {
        matches!(
            code,
            DatabaseBusy
                | DatabaseLocked
                | OperationInterrupted
                | OutOfMemory
                | SystemIoFailure
                | CannotOpen
                | FileLockingProtocolFailed
                | PermissionDenied
        )
    })
}

/// The stored organization, or 409 with what is damaged and, in `limits`, whether it holds everybody up
/// now (`on`) or not (`off`).
pub fn load(conn: &Connection, enforceable: bool) -> ApiResult<Org> {
    store::load(conn).map_err(|error| {
        if missed(&error) {
            return refused(error);
        }
        let mut told = refused(error);
        told.message = format!("组织架构的数据读不出来：{}。", damage(conn));
        // A switch that cannot be read counts as on, as it does for whoever asks for permission.
        let on = conn.query_row("SELECT enforced FROM org_settings WHERE id = 1", [], |r| r.get(0)).unwrap_or(true);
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
/// made, with its revision.
pub fn switch_off(conn: &mut Connection) -> ApiResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(refused)?;
    match store::load(&tx) {
        Ok(org) if !org.draft.members.iter().any(|m| org.draft.is_lost(m)) => {
            let why = "组织架构现在读得出来，也没有人的职位找不到，这次没有改动。请刷新后在页面里开关限制。";
            return Err(ApiError::conflict(why, Some("REVISION_CONFLICT")));
        }
        // Not known to be damaged: nothing is written over it.
        Err(error) if missed(&error) => return Err(refused(error)),
        _ => (),
    }
    let now = util::now_ms();
    if tx.execute("UPDATE org_settings SET enforced = 0, revision = revision + 1, updated_at = ?1 WHERE id = 1", [now])? == 0 {
        // The revision that was lost is not known; the time is above any that was reached by saving.
        tx.execute("INSERT INTO org_settings (id, enforced, revision, updated_at) VALUES (1, 0, ?1, ?1)", [now])?;
    }
    tx.commit()?;
    Ok(())
}
