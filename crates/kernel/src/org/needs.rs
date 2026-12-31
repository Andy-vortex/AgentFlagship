//! What the page of the organization is made of beside the organization itself: who the members are, and what they
//! work with. While one of these cannot be read there is no page, but whether limits hold is another question, with
//! an answer of its own (`unreadable::without_needs`).

use rusqlite::{Connection, ErrorCode};

const APP_SETTINGS_SQL: &str = "SELECT * FROM app_settings";
/// The tables behind it, as the kernel reads them, and how the page calls each.
const TABLES: [(&str, &str); 4] = [
    ("SELECT * FROM custom_agents ORDER BY created_at ASC", "自建成员的资料（名字、提示词这些）"),
    ("SELECT * FROM providers", "接入商的设置"),
    ("SELECT * FROM sessions ORDER BY updated_at DESC, created_at DESC", "对话列表"),
    (APP_SETTINGS_SQL, "程序的设置"),
];
const NAMES: &str = "自建成员的名单";
/// Something the page needs did not come, and each of the tables reads when asked by itself.
const UNKNOWN: &str = "成员的资料这一次没有取到（原因写在内核日志里）";

/// Those that cannot be read now, each with why and the code of the database, in one phrase; `None` when all can.
pub fn unread(conn: &Connection) -> Option<String> {
    let told: Vec<String> = TABLES
        .iter()
        .filter_map(|(sql, name)| {
            let error = read(conn, sql).err()?;
            let whole = *name != TABLES[0].1 || read(conn, "SELECT id FROM custom_agents ORDER BY created_at, id").is_ok();
            let (why, code) = reason(&error);
            Some(format!("{}读不出来（{why}，错误码 {code}）", if whole { name } else { NAMES }))
        })
        .collect();
    (!told.is_empty()).then(|| told.join("；"))
}

/// The same after the page was not to be had.
pub fn missing(conn: &Connection) -> String {
    unread(conn).unwrap_or_else(|| UNKNOWN.into())
}

/// Checks `app_settings` by scanning the table itself (a keyed lookup can miss a damaged table page via its index).
pub fn app_settings(conn: &Connection) -> rusqlite::Result<()> {
    read(conn, APP_SETTINGS_SQL)
}

/// Every row to its last page: a row is only given once all of it was read.
fn read(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

/// What is known of the cause. The database's own words go to the log only.
pub(super) fn reason(error: &rusqlite::Error) -> (&'static str, &'static str) {
    use ErrorCode::*;
    match error.sqlite_error_code() {
        Some(DatabaseCorrupt) => ("数据库文件里存它的地方坏了", "SQLITE_CORRUPT"),
        Some(NotADatabase) => ("数据库文件坏了", "SQLITE_NOTADB"),
        Some(SystemIoFailure) => ("磁盘没能读出来", "SQLITE_IOERR"),
        Some(CannotOpen) => ("数据库文件打不开", "SQLITE_CANTOPEN"),
        Some(PermissionDenied) => ("数据库文件不允许读", "SQLITE_PERM"),
        Some(DatabaseBusy) => ("数据库正忙，过一会儿再试", "SQLITE_BUSY"),
        Some(DatabaseLocked) => ("数据库正忙，过一会儿再试", "SQLITE_LOCKED"),
        Some(Unknown) => ("存它的那张表不见了，或者和这一版对不上", "SQLITE_ERROR"),
        _ => ("具体原因写在内核日志里", "SQLITE_OTHER"),
    }
}
