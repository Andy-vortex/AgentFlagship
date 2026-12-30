//! What is told after the limits went off in spite of damage, and that what is told of them is true: what could not be
//! read, whom a name names, and what a disk did.

use rusqlite::Connection;
use rusqlite::ffi::{SQLITE_CORRUPT, SQLITE_IOERR};

use super::effective::Applied;
use super::store::{self, OrgError};
use super::switched_off::{Note, Rule, forget, read, write, write_fallback};
use super::unreadable::{self, REFUSED_WITHOUT_MEMBERS, load, or_still_on, repair_switch, switch_off};
use super::unreadable_tests::{PAGE, RULES, code, enforced, set_aside, with_bad_page};

const BOTH: [Rule; 2] = [Rule::SubtreeDispatch, Rule::ReviewerOutranks];

fn rules(conn: &Connection) -> (bool, bool) {
    let rules = store::load(conn).unwrap().draft.rules;
    (rules.subtree_dispatch, rules.reviewer_outranks)
}

/// What is told now: whether the switch was mended, and the rules that were lost.
fn told(conn: &Connection) -> Option<(bool, Vec<Rule>)> {
    read(conn).map(|note| (note.repaired, note.rules_lost))
}

// The page of the switch is broken: both rules go from on to off with it, and that stays told, after a restart too.
#[test]
fn rules_that_were_lost_with_the_switch_stay_told() {
    let (dir, conn) = enforced("org-told-page");
    conn.execute_batch(RULES).unwrap();
    let mut conn = with_bad_page(&dir, conn, "org_settings", PAGE, 0xff);
    assert_eq!(told(&conn), None);
    repair_switch(&mut conn).unwrap();
    for _ in 0..2 {
        assert_eq!((rules(&conn), told(&conn)), ((false, false), Some((true, BOTH.to_vec()))));
        drop(conn);
        conn = crate::db::open_database(&dir).unwrap().conn;
    }
}

// Each rule is told by itself, and one that was read is not told as lost.
#[test]
fn only_a_rule_that_could_not_be_read_is_told_as_lost() {
    for (damage, kept, lost) in [
        ("ALTER TABLE org_settings DROP COLUMN revision", (true, true), vec![]),
        (
            "ALTER TABLE org_settings DROP COLUMN rule_subtree_dispatch; ALTER TABLE org_settings DROP COLUMN revision",
            (false, true),
            vec![Rule::SubtreeDispatch],
        ),
        (
            "ALTER TABLE org_settings DROP COLUMN rule_reviewer_outranks; ALTER TABLE org_settings DROP COLUMN revision",
            (true, false),
            vec![Rule::ReviewerOutranks],
        ),
        // Neither on nor off.
        (
            "PRAGMA ignore_check_constraints = ON; UPDATE org_settings SET rule_subtree_dispatch = 5; PRAGMA ignore_check_constraints = OFF; ALTER TABLE org_settings DROP COLUMN revision",
            (false, true),
            vec![Rule::SubtreeDispatch],
        ),
    ] {
        let (_dir, mut conn) = enforced("org-told-rule");
        conn.execute_batch(&format!("{RULES}; {damage}")).unwrap();
        repair_switch(&mut conn).unwrap();
        assert_eq!((rules(&conn), told(&conn)), (kept, Some((true, lost))), "{damage}");
    }
}

// The first way out loses the rules too where the row is gone; where it is there, nothing is lost and nothing is told.
#[test]
fn switching_off_tells_only_what_it_lost() {
    let (_dir, mut conn) = enforced("org-told-off");
    conn.execute_batch(&format!("{RULES}; DELETE FROM org_settings")).unwrap();
    switch_off(&mut conn).unwrap();
    assert_eq!((rules(&conn), told(&conn)), ((false, false), Some((false, BOTH.to_vec()))));

    let (_dir, mut conn) = enforced("org-told-nothing");
    conn.execute_batch(&format!("{RULES}; UPDATE org_positions SET grants_json = '{{}}' WHERE id = 'pos.staff'")).unwrap();
    switch_off(&mut conn).unwrap();
    assert!(!Applied::now(&conn).unwrap().in_force());
    assert_eq!(told(&conn), None);
}

// Mending where the row is gone writes another one, and the rules that went with it are told as lost.
#[test]
fn mending_a_switch_whose_row_is_gone_tells_what_was_lost() {
    let (_dir, mut conn) = enforced("org-told-mended-gone");
    conn.execute_batch(&format!("{RULES}; DELETE FROM org_settings")).unwrap();
    repair_switch(&mut conn).unwrap();
    assert_eq!((rules(&conn), told(&conn)), ((false, false), Some((true, BOTH.to_vec()))));
}

// Mending tries the plain write first, as its question says: a switch that takes it is written where it is, with nothing
// set aside and the rules as they were.
#[test]
fn a_switch_that_takes_writing_is_not_set_aside() {
    let (_dir, mut conn) = enforced("org-plain-first");
    conn.execute_batch(RULES).unwrap();
    repair_switch(&mut conn).unwrap();
    assert_eq!(set_aside(&conn), [""; 0], "nothing is set aside that takes writing");
    let org = store::load(&conn).unwrap();
    assert_eq!((org.draft.enforced, org.revision, rules(&conn), told(&conn)), (false, 8, (true, true), Some((true, vec![]))));
}

// It is only told: while the switch reads on or cannot be read, the row is no permission and is not shown. The limits go
// off all the same where it cannot be written.
#[test]
fn what_is_told_decides_nothing() {
    let (_dir, mut conn) = enforced("org-told-only");
    repair_switch(&mut conn).unwrap();
    assert!(told(&conn).is_some());
    conn.execute("UPDATE org_settings SET enforced = 1", []).unwrap();
    assert!(Applied::now(&conn).unwrap().in_force() && told(&conn).is_none());
    conn.execute_batch("ALTER TABLE org_settings RENAME TO kept").unwrap();
    assert!(Applied::now(&conn).is_err() && told(&conn).is_none());

    for damage in ["DELETE FROM org_settings", "ALTER TABLE org_settings DROP COLUMN revision"] {
        let (_dir, mut conn) = enforced("org-told-stuck");
        conn.execute_batch(&format!("{damage}; CREATE TRIGGER t BEFORE INSERT ON app_settings BEGIN SELECT RAISE(ABORT, 'x'); END"))
            .unwrap();
        if damage.starts_with("DELETE") { switch_off(&mut conn) } else { repair_switch(&mut conn) }.unwrap();
        assert!(!Applied::now(&conn).unwrap().in_force() && told(&conn).is_none(), "{damage}");
    }
}

// The organization reads, the list of members does not, and the limits hold: that is what every answer says. Before, it was
// that the organization can be read and that a reload helps.
#[test]
fn a_list_of_members_that_cannot_be_read_is_told_as_that() {
    let gone = "PRAGMA foreign_keys = OFF; ALTER TABLE custom_agents RENAME TO elsewhere";
    let (_dir, mut conn) = enforced("org-told-members");
    conn.execute_batch(gone).unwrap();
    assert_eq!(Applied::now(&conn).map(drop).unwrap_err().message, REFUSED_WITHOUT_MEMBERS);
    let error = switch_off(&mut conn).unwrap_err();
    assert_eq!((error.status, error.code), (axum::http::StatusCode::CONFLICT, Some("ORG_SWITCH_NOT_REACHED")));
    assert!(error.message.starts_with("限制没有关掉，仍在生效：自建成员的名单读不出来"), "{}", error.message);
    assert!(!error.message.contains("刷新"), "{}", error.message);
    assert!(store::load(&conn).unwrap().draft.enforced, "nothing was written");
    repair_switch(&mut conn).unwrap();
    assert!(!Applied::now(&conn).unwrap().in_force());
    // Off, the list holds nobody up, and the answer is the one there was.
    assert_eq!(code(switch_off(&mut conn)), "REVISION_CONFLICT");
}

// A save that failed because of something else does not blame the table of the switch.
#[test]
fn a_save_that_failed_elsewhere_does_not_blame_the_switch() {
    let (_dir, mut conn) = enforced("org-told-elsewhere");
    conn.execute_batch("CREATE TRIGGER t BEFORE DELETE ON org_positions BEGIN SELECT RAISE(ABORT, 'x'); END").unwrap();
    let org = store::load(&conn).unwrap();
    let off = super::model::Draft { enforced: false, ..org.draft.clone() };
    let done = store::replace(&mut conn, org.revision, off, |_, _| Ok(())).map(drop);
    assert!(matches!(done, Err(OrgError::Sql(_))));
    let error = or_still_on(&conn, done).map(drop).unwrap_err();
    assert_eq!(error.code, Some("ORG_SWITCH_NOT_REACHED"));
    assert!(error.message.contains("坏的不是总开关那张表"), "{}", error.message);
    assert_eq!(store::load(&conn).unwrap(), org, "asking whether the switch takes writing writes nothing");
    repair_switch(&mut conn).unwrap();
    assert!(!Applied::now(&conn).unwrap().in_force());
}

// The question before the limits go off says which parts can be read, so each is asked by itself.
#[test]
fn each_part_is_read_by_itself() {
    for (damage, unread) in [
        ("DELETE FROM org_settings", vec!["switch", "rules"]),
        ("ALTER TABLE org_settings DROP COLUMN rule_subtree_dispatch", vec!["rules"]),
        ("UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'", vec!["positions"]),
        ("PRAGMA foreign_keys = OFF; ALTER TABLE org_departments RENAME TO elsewhere", vec!["departments"]),
        ("PRAGMA foreign_keys = OFF; ALTER TABLE org_members RENAME TO elsewhere", vec!["members"]),
        ("ALTER TABLE org_settings DROP COLUMN revision", vec![]),
    ] {
        let (_dir, conn) = enforced("org-readable");
        conn.execute_batch(damage).unwrap();
        let answer = |enforceable| format!("{:?}", load(&conn, enforceable).map(drop).unwrap_err());
        for part in ["switch", "rules", "positions", "departments", "members"] {
            let read = !unread.contains(&part);
            assert!(answer(true).contains(&format!("\"{part}\": Bool({read})")), "{damage} {part}: {}", answer(true));
        }
        assert!(!answer(false).contains("readable"), "nothing more is said while nothing is enforced");
    }
}

/// The user has the switch mended while a view or trigger called `name` is broken: he is told `shown`, all of it.
fn told_as(name: &str, shown: &str) {
    let quoted = name.replace('"', "\"\"");
    for (kind, made) in [
        ("视图", format!("CREATE VIEW \"{quoted}\" AS SELECT x FROM nowhere")),
        ("触发器", format!("CREATE TRIGGER \"{quoted}\" AFTER UPDATE ON org_members BEGIN INSERT INTO nowhere VALUES (1); END")),
    ] {
        let (_dir, mut conn) = enforced("org-name-whole");
        conn.execute_batch(&format!("ALTER TABLE org_settings DROP COLUMN revision; {made}")).unwrap();
        let error = repair_switch(&mut conn).unwrap_err();
        assert_eq!(error.code, Some("ORG_SWITCH_NOT_MENDED"));
        assert!(error.message.contains(&format!("数据库里的{kind}“{shown}”本身有错")), "{}", error.message);
    }
}

#[test]
fn a_name_with_a_colon_is_told_whole() {
    for name in ["a: <b>x", "a: b: c", "x after rename: y", "say \"@me\" [1]"] {
        told_as(name, name);
    }
    // Another one has the beginning of it for a name, and is whole: whichever was made first.
    let (short, broken) = ("CREATE VIEW a AS SELECT 1", "CREATE VIEW \"a: b\" AS SELECT x FROM nowhere");
    for made in [[short, broken], [broken, short]] {
        let (_dir, mut conn) = enforced("org-name-two");
        conn.execute_batch(&format!("ALTER TABLE org_settings DROP COLUMN revision; {}", made.join("; "))).unwrap();
        let told = repair_switch(&mut conn).unwrap_err().message;
        assert!(told.contains("视图“a: b”本身"), "{made:?}: {told}");
    }
}

#[test]
fn a_name_with_a_line_break_is_told_whole_and_on_one_line() {
    told_as("one\ntwo\tthree", "one\\u{a}two\\u{9}three");
}

#[test]
fn a_long_name_is_told_whole() {
    let name = format!("{}尾", "长".repeat(199));
    told_as(&name, &name);
}

#[test]
fn a_name_with_emoji_is_told_whole() {
    let name = "👨‍👩‍👧 ❤️ 数据";
    told_as(name, name);
}

// Letters written from the right are letters; a mark that turns the text around it is written out, as is one that shows nothing.
#[test]
fn a_name_written_from_the_right_is_told_whole() {
    told_as("שלום مرحبا", "שלום مرحبا");
    told_as("a\u{202E}b\u{200B}c", "a\\u{202e}b\\u{200b}c");
}

// Only a disk is called a disk, and then the disk is what the user is sent to look at.
#[test]
fn a_disk_that_fails_while_mending_is_told_as_that() {
    let (_dir, conn) = enforced("org-disk-mending");
    let failed = |code| unreadable::not_mended(&conn, rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None));
    let error = failed(SQLITE_IOERR);
    assert_eq!((error.status, error.code), (axum::http::StatusCode::CONFLICT, Some("ORG_SWITCH_NOT_MENDED")));
    assert_eq!(error.message, "限制没有关掉，仍在生效：开关没有修好，什么都没有改。磁盘没能读写数据库文件，请先检查磁盘，再点一次。");
    assert!(!failed(SQLITE_CORRUPT).message.contains("磁盘"));
}

// Even when `app_settings` is damaged, `forget` still clears the fallback table so an older note cannot resurface later,
// while still reporting the `app_settings` error.
#[test]
fn forget_clears_fallback_even_when_app_settings_is_damaged() {
    let (dir, conn) = enforced("org-forget-fallback");
    conn.execute("UPDATE org_settings SET enforced = 0", []).unwrap();
    write(&conn, &Note::new(false, vec![])).unwrap();
    write_fallback(&conn, &Note::new(true, vec![Rule::SubtreeDispatch])).unwrap();
    let conn = with_bad_page(&dir, conn, "app_settings", PAGE, 0xff);
    assert!(read(&conn).is_some(), "fallback note is readable before forget");
    assert!(forget(&conn).is_err(), "app_settings failure is still reported");
    let left: i64 = conn.query_row("SELECT count(*) FROM org_switched_off", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0, "fallback table must be cleared even if app_settings failed");
    assert_eq!(read(&conn), None);
}
