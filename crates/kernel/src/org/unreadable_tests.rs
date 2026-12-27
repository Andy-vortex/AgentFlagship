//! What the user is told while the organization cannot be read, and that he can always switch its limits off.

use std::sync::atomic::{AtomicI32, Ordering};

use rusqlite::Connection;
use rusqlite::ffi::{SQLITE_BUSY, SQLITE_CANTOPEN, SQLITE_IOERR};

use super::effective::Applied;
use super::store;
use super::unreadable::{NOT_READ, REFUSED, is_passing, load, switch_off};
use crate::error::ApiError;

/// From here on reading `table` ends with `code`, as SQLite reports a lock or a disk that does not answer.
pub(crate) fn fail_reading(conn: &mut Connection, table: &str, code: i32) {
    fail_with(conn, code);
    let columns = match table {
        "org_settings" => {
            "fail() AS id, fail() AS enforced, 0 AS rule_subtree_dispatch, 0 AS rule_reviewer_outranks, 1 AS revision, 0 AS updated_at"
        }
        _ => "fail() AS id, 0 AS created_at, 0 AS updated_at, '' AS name, 0 AS sort_order",
    };
    conn.execute_batch(&format!("ALTER TABLE {table} RENAME TO kept; CREATE VIEW {table} AS SELECT {columns};")).unwrap();
}

/// What it ends with from now on.
pub(crate) fn fail_with(conn: &mut Connection, code: i32) {
    let now = AtomicI32::new(code);
    let fail = move |_: &rusqlite::functions::Context| -> rusqlite::Result<i64> {
        Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(now.load(Ordering::Relaxed)), None))
    };
    conn.create_scalar_function("fail", 0, rusqlite::functions::FunctionFlags::SQLITE_UTF8, fail).unwrap();
}

/// The table is there again, as it was.
pub(crate) fn read_again(conn: &mut Connection, table: &str) {
    conn.execute_batch(&format!("DROP VIEW {table}; ALTER TABLE kept RENAME TO {table}")).unwrap();
}

/// An organization in force.
fn enforced(label: &str) -> (crate::util::TestDir, Connection) {
    let dir = crate::util::test_dir(label);
    let conn = crate::db::open_database(&dir).unwrap().conn;
    conn.execute("UPDATE org_settings SET enforced = 1", []).unwrap();
    assert!(Applied::now(&conn).unwrap().in_force());
    (dir, conn)
}

fn asked(conn: &Connection) -> ApiError {
    Applied::now(conn).map(drop).unwrap_err()
}

/// The answer of the page's own question.
fn shown(conn: &Connection) -> (String, String) {
    let detail = format!("{:?}", load(conn, true).map(drop).unwrap_err());
    let limits = if detail.contains("(\"limits\", \"on\")") {
        "on"
    } else if detail.contains("(\"limits\", \"off\")") {
        "off"
    } else {
        ""
    };
    (load(conn, true).map(drop).unwrap_err().message, limits.into())
}

#[test]
fn a_disk_that_goes_on_failing_is_not_a_bad_moment() {
    let (_dir, mut conn) = enforced("org-disk");
    for code in [SQLITE_IOERR, SQLITE_CANTOPEN] {
        fail_reading(&mut conn, "org_departments", code);
        for (error, told) in [(asked(&conn), NOT_READ), (asked(&conn), NOT_READ), (asked(&conn), REFUSED), (asked(&conn), REFUSED)] {
            assert_eq!((error.message.as_str(), is_passing(&error)), (told, told == NOT_READ));
        }
        // The page says so too, and that the limits hold, which is what offers the way out.
        let sentence = "组织架构的数据读不出来：一连几次都没能从磁盘上读到，可能是磁盘或数据库文件坏了。";
        assert_eq!(shown(&conn), (sentence.into(), "on".into()));
        // Once it was read, the next failure is a first one again.
        read_again(&mut conn, "org_departments");
        assert!(Applied::now(&conn).unwrap().in_force());
    }
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    assert!(is_passing(&asked(&conn)) && is_passing(&asked(&conn)));
    read_again(&mut conn, "org_departments");
    load(&conn, true).map(drop).unwrap();
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    assert!(is_passing(&asked(&conn)) && is_passing(&asked(&conn)) && !is_passing(&asked(&conn)));
}

#[test]
fn a_busy_database_stays_a_bad_moment() {
    let (_dir, mut conn) = enforced("org-busy");
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    assert!(is_passing(&asked(&conn)) && is_passing(&asked(&conn)));
    fail_with(&mut conn, SQLITE_BUSY);
    for _ in 0..5 {
        assert!(is_passing(&asked(&conn)) && is_passing(&load(&conn, true).map(drop).unwrap_err()));
        assert!(is_passing(&switch_off(&mut conn).unwrap_err()), "nothing is written over what may be whole");
    }
    read_again(&mut conn, "org_departments");
    assert!(Applied::now(&conn).unwrap().in_force());
}

// The limits go off at the first click, whether or not the page has given the disk up already, and nothing but
// the switch is written.
#[test]
fn limits_go_off_although_the_disk_does_not_answer() {
    let (_dir, mut conn) = enforced("org-disk-off");
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    assert!(is_passing(&asked(&conn)));
    switch_off(&mut conn).unwrap();
    assert!(!Applied::now(&conn).unwrap().in_force());
    for _ in 0..2 {
        let _ = load(&conn, true).map(drop).unwrap_err();
    }
    assert_eq!(shown(&conn).1, "off");
    read_again(&mut conn, "org_departments");
    let org = store::load(&conn).unwrap();
    assert!(!org.draft.enforced && org.draft.positions.len() == 5 && org.revision == 2);
}

// The switch itself is out of reach: that the user said so counts instead, for every process that asks, until the
// switch can be read again. Then it says itself how it is, and the next save forgets the rest.
#[test]
fn limits_go_off_although_the_switch_cannot_be_reached() {
    let noted = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM app_settings WHERE key = 'org:limits-off:v1'", [], |r| r.get(0)).unwrap()
    };
    for gone in [false, true] {
        let (dir, mut conn) = enforced("org-switch-gone");
        if gone {
            conn.execute_batch("ALTER TABLE org_settings RENAME TO kept").unwrap();
        } else {
            fail_reading(&mut conn, "org_settings", SQLITE_IOERR);
        }
        asked(&conn);
        assert_eq!(noted(&conn), 0, "asking writes nothing");
        switch_off(&mut conn).unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force() && noted(&conn) == 1);
        for _ in 0..2 {
            let _ = load(&conn, true).map(drop).unwrap_err();
        }
        assert_eq!(shown(&conn).1, "off");
        if !gone {
            // A lock says nothing against the switch, so nobody is let through by the old word.
            fail_with(&mut conn, SQLITE_BUSY);
            assert!(is_passing(&asked(&conn)));
            conn.execute_batch("DROP VIEW org_settings").unwrap();
        }
        let other = Connection::open(dir.join("history.db")).unwrap();
        assert!(!Applied::now(&other).unwrap().in_force());
        conn.execute_batch("ALTER TABLE kept RENAME TO org_settings").unwrap();
        assert!(Applied::now(&conn).unwrap().in_force(), "it is on, and the page shows it on");
        let org = store::load(&conn).unwrap();
        let off = super::model::Draft { enforced: false, ..org.draft };
        assert!(store::replace(&mut conn, org.revision, off, |_, _| Ok(())).is_ok());
        assert_eq!(noted(&conn), 0);
    }
}

#[test]
fn a_database_that_takes_no_writing_says_that_the_limits_are_still_on() {
    let (_dir, mut conn) = enforced("org-read-only");
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    conn.pragma_update(None, "query_only", true).unwrap();
    let error = switch_off(&mut conn).unwrap_err();
    assert_eq!((error.status, error.code), (axum::http::StatusCode::CONFLICT, Some("ORG_NOT_SWITCHED_OFF")));
    assert!(error.message.starts_with("限制还没有关掉：") && error.message.ends_with("处理好再点一次。"), "{}", error.message);
}
