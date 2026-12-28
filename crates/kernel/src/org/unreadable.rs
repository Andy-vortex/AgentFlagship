//! What the user is told when the stored organization cannot be read (only after an edit by hand or
//! damage), and the way out of its limits. While they are on, nobody may lead, plan or use a listed thing
//! then: what cannot be read is no permission. Nothing here lifts that by itself; the limits go off when
//! the user says so, and only the switch is written. The damaged rows stay as they are.

use std::cell::Cell;

use axum::http::StatusCode;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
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
/// 409 when the switch stays on because the file takes no writing.
pub const NOT_WRITTEN_CODE: &str = "ORG_NOT_SWITCHED_OFF";
const NOT_WRITTEN: &str =
    "限制没有关掉，仍在生效：数据库文件现在写不进去。请看看磁盘是不是满了、坏了，或者这个文件不允许写入，处理好再点一次。";
/// 409 when the switch stays on because the table it is in takes no writing: [`repair_switch`] helps.
pub const SWITCH_DAMAGED_CODE: &str = "ORG_SWITCH_DAMAGED";
const SWITCH_DAMAGED: &str =
    "限制没有关掉，仍在生效：存总开关的那张表坏了，写不进去。可以在“设置 → 团队 → 组织架构”里点“修好开关并关掉限制”。";
/// 409 when the user had the switch mended and that did not work, though the file as a whole can be written.
pub const NOT_MENDED_CODE: &str = "ORG_SWITCH_NOT_MENDED";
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

/// Whether limits hold now. The switch alone says so, and nothing is remembered beside it: one that cannot be
/// read is the error, as nobody can say it is off, whatever the user said of it some other time. He is heard by
/// making it readable ([`repair_switch`]).
pub(super) fn limits_hold(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT enforced FROM org_settings WHERE id = 1", [], |r| r.get(0))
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
/// made, with its revision. It says yes only when the switch now reads off; otherwise the limits hold, and the
/// answer says so, why, and what helps: another try, or [`repair_switch`].
pub fn switch_off(conn: &mut Connection) -> ApiResult<()> {
    let tx = begin(conn).map_err(still_on)?;
    match store::load(&tx) {
        Ok(org) if !org.draft.members.iter().any(|m| org.draft.is_lost(m)) => {
            was_read();
            let why = "组织架构现在读得出来，也没有人的职位找不到，这次没有改动。请刷新后在页面里开关限制。";
            return Err(ApiError::conflict(why, Some("REVISION_CONFLICT")));
        }
        // Another try will tell; nothing is written over what may be whole.
        Err(error) if is_busy(&error) => return Err(refused(error)),
        _ => (),
    }
    // A page that could not be read spoils the transaction it was read in: nothing could be written there any more.
    drop(tx);
    let tx = begin(conn).map_err(still_on)?;
    match write_off(&tx).and_then(|()| tx.commit()) {
        // They are off already, though nothing could be written.
        Err(_) if limits_hold(conn).is_ok_and(|on| !on) => Ok(()),
        done => done.map_err(still_on),
    }
}

/// The other half of the way out, for a switch that takes no writing. The user confirms it apart from
/// [`switch_off`], and nothing does it by itself: the table that holds the switch is set aside under another
/// name, with all that is in it, and a new one says off. The rules are taken over where they can be read. No
/// other table is touched. Where plain writing does, nothing is set aside. All that is read of the old table is
/// read before anything is written, as a damaged page spoils the transaction it is read in.
pub fn repair_switch(conn: &mut Connection) -> ApiResult<()> {
    match limits_hold(conn) {
        Ok(false) => return Ok(()),
        Err(error) if is_busy(&error) => return Err(refused(error)),
        _ => (),
    }
    let kept = kept(conn);
    let tx = begin(conn).map_err(not_mended)?;
    match write_off(&tx).and_then(|()| tx.commit()) {
        Ok(()) => return Ok(()),
        Err(error) if is_busy(&error) => return Err(refused(error)),
        Err(_) => (),
    }
    let tx = begin(conn).map_err(not_mended)?;
    rebuild(&tx, kept).and_then(|()| tx.commit()).map_err(not_mended)
}

/// A save that was to switch the limits off and failed: while they hold, the way out is told with it.
pub fn or_still_on<T>(conn: &Connection, done: Result<T, OrgError>) -> ApiResult<Result<T, OrgError>> {
    match done {
        Err(OrgError::Sql(error)) if !is_busy(&error) && limits_hold(conn).is_ok_and(|on| on) => Err(still_on(error)),
        done => Ok(done),
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    missed(error) == Some(Missed::Busy)
}

fn begin(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
}

fn write_off(tx: &Connection) -> rusqlite::Result<()> {
    let now = util::now_ms();
    if tx.execute("UPDATE org_settings SET enforced = 0, revision = revision + 1, updated_at = ?1 WHERE id = 1", [now])? == 0 {
        // The revision that was lost is not known; the time is above any that was reached by saving.
        tx.execute("INSERT INTO org_settings (id, enforced, revision, updated_at) VALUES (1, 0, ?1, ?1)", [now])?;
    }
    reads_off(tx)
}

/// What was written is what counts: a write that took no hold is none.
fn reads_off(tx: &Connection) -> rusqlite::Result<()> {
    if limits_hold(tx)? { Err(rusqlite::Error::StatementChangedRows(0)) } else { Ok(()) }
}

/// What a new table takes over from the one that is set aside: each where it can be read.
struct Kept {
    subtree: bool,
    outranks: bool,
    revision: Option<i64>,
}

fn kept(conn: &Connection) -> Kept {
    let read = |column: &str| conn.query_row(&format!("SELECT {column} FROM org_settings WHERE id = 1"), [], |r| r.get::<_, i64>(0)).ok();
    Kept {
        subtree: read("rule_subtree_dispatch") == Some(1),
        outranks: read("rule_reviewer_outranks") == Some(1),
        revision: read("revision").filter(|r| (1..i64::MAX).contains(r)),
    }
}

/// Reads nothing of the old table.
fn rebuild(tx: &Connection, kept: Kept) -> rusqlite::Result<()> {
    let now = util::now_ms();
    let Kept { subtree, outranks, revision } = kept;
    let revision = revision.map_or(now, |r| r + 1);
    let there = "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = 'org_settings'";
    if tx.query_row(there, [], |r| r.get::<_, i64>(0))? > 0 {
        tx.execute_batch(&format!("ALTER TABLE org_settings RENAME TO org_settings_damaged_{now}"))?;
    }
    tx.execute_batch(store::settings_table())?;
    tx.execute(
        "INSERT INTO org_settings (id, enforced, rule_subtree_dispatch, rule_reviewer_outranks, revision, updated_at) VALUES (1, 0, ?1, ?2, ?3, ?4)",
        params![subtree, outranks, revision, now],
    )?;
    reads_off(tx)
}

/// The switch was not written, so the limits are as they were.
fn still_on(error: rusqlite::Error) -> ApiError {
    if is_busy(&error) {
        return refused(error);
    }
    // The file as a whole takes nothing; anything else is about the one table.
    if takes_nothing(&error) {
        conflict(error, NOT_WRITTEN, NOT_WRITTEN_CODE)
    } else {
        conflict(error, SWITCH_DAMAGED, SWITCH_DAMAGED_CODE)
    }
}

fn takes_nothing(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::*;
    matches!(error.sqlite_error_code(), Some(ReadOnly | DiskFull | CannotOpen | PermissionDenied))
}

/// Mending did not work, and nothing was changed. The disk is to blame only where it is.
fn not_mended(error: rusqlite::Error) -> ApiError {
    use rusqlite::ErrorCode::*;
    if is_busy(&error) || takes_nothing(&error) {
        return still_on(error);
    }
    let why = match error.sqlite_error_code() {
        Some(SystemIoFailure) => "磁盘没能读写数据库文件，请先检查磁盘，再点一次".to_string(),
        Some(DatabaseCorrupt | NotADatabase) => {
            "数据库文件坏得不止存总开关的那张表，新的表写不进去。再点一次也没有用，要换回一份完好的数据库文件".into()
        }
        _ => match in_the_way(&error.to_string()) {
            Some(what) => format!("数据库里的{what}本身有错，数据库因此不让换掉存总开关的那张表。要先改好或删掉它，再点一次"),
            None => "数据库不接受这一步，具体原因写在内核日志里。再点一次多半也一样".into(),
        },
    };
    conflict(error, format!("限制没有关掉，仍在生效：开关没有修好，什么都没有改。{why}。"), NOT_MENDED_CODE)
}

/// The view or trigger for which SQLite refused to rename a table, by its message `error in view x: …`.
fn in_the_way(error: &str) -> Option<String> {
    let (_, rest) = error.split_once("error in ")?;
    let (kind, rest) = rest.split_once(' ')?;
    let kind = match kind {
        "view" => "视图",
        "trigger" => "触发器",
        _ => return None,
    };
    let name = rest.split(" after rename").next()?.split(": ").next()?;
    Some(format!("{kind}“{}”", clean(name, model::POSITION_NAME.1)))
}

fn conflict(error: rusqlite::Error, told: impl Into<String>, code: &'static str) -> ApiError {
    let mut error = ApiError::from(error).retold(told, code);
    error.status = StatusCode::CONFLICT;
    error
}
