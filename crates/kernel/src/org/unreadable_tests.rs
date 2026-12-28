//! What the user is told while the organization cannot be read, and that he can always switch its limits off.

use std::sync::atomic::{AtomicI32, Ordering};

use rusqlite::Connection;
use rusqlite::ffi::{SQLITE_BUSY, SQLITE_CANTOPEN, SQLITE_IOERR};
use rusqlite::functions::FunctionFlags;

use super::effective::Applied;
use super::store::{self, OrgError};
use super::unreadable::{NOT_READ, REFUSED, is_passing, load, or_still_on, repair_switch, switch_off};
use crate::error::ApiError;

const FAILING: FunctionFlags = FunctionFlags::SQLITE_UTF8.union(FunctionFlags::SQLITE_DETERMINISTIC);

/// From here on reading `table` ends with `code`, as SQLite reports a lock or a disk that does not answer.
pub(crate) fn fail_reading(conn: &mut Connection, table: &str, code: i32) {
    // Its row is put in before anything fails.
    conn.create_scalar_function("fail", 0, FAILING, |_| Ok(1)).unwrap();
    let made = match table {
        // A table, as only one can be set aside.
        "org_settings" => {
            "TABLE org_settings (id INTEGER PRIMARY KEY, enforced AS (fail()), rule_subtree_dispatch, rule_reviewer_outranks, revision, updated_at);
             INSERT INTO org_settings (id) VALUES (1)"
        }
        _ => &format!("VIEW {table} AS SELECT fail() AS id, 0 AS created_at, 0 AS updated_at, '' AS name, 0 AS sort_order"),
    };
    conn.execute_batch(&format!("ALTER TABLE {table} RENAME TO kept; CREATE {made};")).unwrap();
    fail_with(conn, code);
}

/// What it ends with from now on.
pub(crate) fn fail_with(conn: &mut Connection, code: i32) {
    let now = AtomicI32::new(code);
    let fail = move |_: &rusqlite::functions::Context| -> rusqlite::Result<i64> {
        Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(now.load(Ordering::Relaxed)), None))
    };
    conn.create_scalar_function("fail", 0, FAILING, fail).unwrap();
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

fn code(done: Result<(), ApiError>) -> &'static str {
    done.unwrap_err().code.unwrap()
}

/// What was set aside, as the page never shows it: the tables' names.
fn set_aside(conn: &Connection) -> Vec<String> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name LIKE 'org_settings_damaged_%'").unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

const RULES: &str = "UPDATE org_settings SET revision = 7, rule_subtree_dispatch = 1, rule_reviewer_outranks = 1";
const BROKEN: &str = "UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'";

// The switch reads on, but its row takes no writing: no answer may be a yes, however often it is asked, and the
// user's second way out turns it off for good.
#[test]
fn a_switch_that_was_not_written_is_never_told_as_off() {
    for damage in [
        "ALTER TABLE org_settings DROP COLUMN revision",
        "CREATE TRIGGER t BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(ABORT, 'x'); END",
        "CREATE TRIGGER t BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER t AFTER UPDATE ON org_settings WHEN new.enforced = 0 BEGIN UPDATE org_settings SET enforced = 1; END",
    ] {
        let (dir, mut conn) = enforced("org-switch-stuck");
        conn.execute_batch(&format!("{RULES}; {BROKEN}; {damage}")).unwrap();
        for _ in 0..2 {
            let error = switch_off(&mut conn).unwrap_err();
            assert_eq!((error.status, error.code), (axum::http::StatusCode::CONFLICT, Some("ORG_SWITCH_DAMAGED")), "{damage}");
            assert!(error.message.starts_with("限制没有关掉，仍在生效：") && error.message.contains("修好开关并关掉限制"));
            assert_eq!((asked(&conn).message.as_str(), shown(&conn).1.as_str()), (REFUSED, "on"), "{damage}");
        }
        assert_eq!(set_aside(&conn), [""; 0], "nothing is mended by itself");
        repair_switch(&mut conn).unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force());
        assert_eq!(shown(&conn).1, "off");
        // The old table is all there, and only the switch is another one.
        let kept = set_aside(&conn);
        let old = format!("SELECT enforced, rule_subtree_dispatch FROM {}", kept[0]);
        assert_eq!((kept.len(), conn.query_row(&old, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()), (1, (1, 1)), "{damage}");
        conn.execute(
            "UPDATE org_positions SET grants_json = (SELECT grants_json FROM org_positions WHERE id = 'pos.gm') WHERE id = 'pos.staff'",
            [],
        )
        .unwrap();
        let org = store::load(&conn).unwrap();
        assert!(!org.draft.enforced && org.draft.rules.subtree_dispatch && org.draft.rules.reviewer_outranks, "{damage}");
        assert!(if damage.contains("COLUMN") { org.revision > 7 } else { org.revision == 8 }, "{damage}: {}", org.revision);
        // It can be saved again, and is off after a restart too.
        let mut next = org.draft.clone();
        next.rules.subtree_dispatch = false;
        assert!(store::replace(&mut conn, org.revision, next, |_, _| Ok(())).is_ok());
        drop(conn);
        assert!(!Applied::now(&crate::db::open_database(&dir).unwrap().conn).unwrap().in_force());
    }
}

// A save that was to switch the limits off is told the same way, and one whose switch took no hold is no save.
#[test]
fn a_save_that_leaves_the_switch_on_is_none() {
    for damage in [
        "BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(ABORT, 'x'); END",
        "BEFORE UPDATE ON org_settings BEGIN SELECT RAISE(IGNORE); END",
    ] {
        let (_dir, mut conn) = enforced("org-save-stuck");
        conn.execute_batch(&format!("CREATE TRIGGER t {damage}")).unwrap();
        let org = store::load(&conn).unwrap();
        let off = super::model::Draft { enforced: false, ..org.draft.clone() };
        let done = store::replace(&mut conn, org.revision, off, |_, _| Ok(())).map(drop);
        assert!(matches!(done, Err(OrgError::Sql(_))));
        assert_eq!(or_still_on(&conn, done).map(drop).unwrap_err().code, Some("ORG_SWITCH_DAMAGED"));
        assert!(Applied::now(&conn).unwrap().in_force() && store::load(&conn).unwrap().draft == org.draft);
        repair_switch(&mut conn).unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force());
    }
}

// What the user clicked counts by what the switch reads and by nothing else: no click is kept for a later time at
// which the switch cannot be read, whether that comes after a repair, a restart, another file or a new table.
#[test]
fn no_click_counts_for_another_time() {
    for gone in [false, true] {
        let (dir, mut conn) = enforced("org-switch-gone");
        let lose = |conn: &mut Connection| {
            if gone {
                conn.execute_batch("ALTER TABLE org_settings RENAME TO kept").unwrap()
            } else {
                fail_reading(conn, "org_settings", SQLITE_IOERR)
            }
        };
        let refuses = |conn: &Connection| (0..4).all(|_| Applied::now(conn).is_err());
        lose(&mut conn);
        assert!(refuses(&conn));
        // A click that could not be carried out is told so, and lets nobody through.
        assert_eq!(code(switch_off(&mut conn)), "ORG_SWITCH_DAMAGED");
        assert!(refuses(&conn));
        // The table comes back as it was: on. Lost again, and nobody clicked: it holds.
        conn.execute_batch(if gone { "SELECT 1" } else { "DROP TABLE org_settings" }).unwrap();
        conn.execute_batch("ALTER TABLE kept RENAME TO org_settings").unwrap();
        assert!(Applied::now(&conn).unwrap().in_force());
        assert_eq!(code(switch_off(&mut conn)), "REVISION_CONFLICT");
        lose(&mut conn);
        assert!(refuses(&conn));
        // The click that is carried out, while it cannot be read: it reads off from here on, for everybody.
        repair_switch(&mut conn).unwrap();
        let other = Connection::open(dir.join("history.db")).unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force() && !Applied::now(&other).unwrap().in_force());
        repair_switch(&mut conn).unwrap();
        assert_eq!(set_aside(&conn).len(), usize::from(!gone), "a second one has nothing to do");
        drop((conn, other));
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert!(!Applied::now(&conn).unwrap().in_force());
        // Lost a third time, also after a restart or in a table made anew without its row: that click is over.
        conn.execute_batch("DROP TABLE kept; ALTER TABLE org_settings RENAME TO kept").unwrap();
        assert!(refuses(&conn));
        drop(conn);
        conn = crate::db::open_database(&dir).unwrap().conn;
        assert!(refuses(&conn));
        conn.execute_batch(store::settings_table()).unwrap();
        assert!(refuses(&conn));
        assert_eq!(
            conn.query_row("SELECT count(*) FROM app_settings WHERE key LIKE 'org:limits%'", [], |r| r.get::<_, i64>(0)).unwrap(),
            0
        );
        switch_off(&mut conn).unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force());
    }
}

#[test]
fn a_busy_switch_is_neither_written_nor_set_aside() {
    let (_dir, mut conn) = enforced("org-switch-busy");
    fail_reading(&mut conn, "org_settings", SQLITE_BUSY);
    for _ in 0..4 {
        assert!(
            is_passing(&asked(&conn))
                && is_passing(&switch_off(&mut conn).unwrap_err())
                && is_passing(&repair_switch(&mut conn).unwrap_err())
        );
    }
    assert_eq!(set_aside(&conn), [""; 0]);
}

#[test]
fn a_database_that_takes_no_writing_says_that_the_limits_are_still_on() {
    let (_dir, mut conn) = enforced("org-read-only");
    fail_reading(&mut conn, "org_departments", SQLITE_IOERR);
    conn.pragma_update(None, "query_only", true).unwrap();
    let error = switch_off(&mut conn).unwrap_err();
    assert_eq!((error.status, error.code), (axum::http::StatusCode::CONFLICT, Some("ORG_NOT_SWITCHED_OFF")));
    assert!(error.message.starts_with("限制没有关掉，仍在生效：") && error.message.ends_with("处理好再点一次。"), "{}", error.message);
    // Mending the table is no way round that: it says the same, and nothing has changed.
    assert_eq!(code(repair_switch(&mut conn)), "ORG_NOT_SWITCHED_OFF");
    // Asked until the disk counts as gone.
    let _ = [asked(&conn), asked(&conn)];
    assert_eq!(shown(&conn).1, "on");
}
