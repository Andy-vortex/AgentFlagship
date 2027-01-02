use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::model::{self, Draft, Problem};
use super::store::{self, Org, OrgError, load};
use crate::{db, util};

const SCHEMA: &str = include_str!("../../sql/010_org.sql");
const TABLES: [&str; 4] = ["org_departments", "org_members", "org_positions", "org_settings"];

fn steps_through(version: i64) -> &'static [db::Migration] {
    let count = db::MIGRATIONS.iter().filter(|m| m.version <= version).count();
    &db::MIGRATIONS[..count]
}

/// `store::replace` with nothing to object.
fn replace(conn: &mut Connection, revision: i64, draft: Draft) -> Result<(Org, bool), OrgError> {
    store::replace(conn, revision, draft, |_, _| Ok(()))
}

/// A database with the steps through version 10.
fn at_version_10() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    db::run_migrations(&conn, steps_through(10)).unwrap();
    conn
}

/// Every row of `table` with every column as an SQL literal.
fn dump(conn: &Connection, table: &str) -> Vec<String> {
    let columns: Vec<String> = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(|name| format!("quote({})", name.unwrap()))
        .collect();
    let sql = format!("SELECT {} FROM {table} ORDER BY 1", columns.join(" || ',' || "));
    conn.prepare(&sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

fn dump_all(conn: &Connection) -> Vec<Vec<String>> {
    TABLES.iter().map(|table| dump(conn, table)).collect()
}

fn objects(conn: &Connection) -> BTreeSet<(String, String, String)> {
    conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// A full, valid organization as a request would carry it.
fn sample() -> Value {
    let staff = json!({
        "canSupervise": false, "canReview": false, "canWrite": true, "roles": ["implement", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": false, "mcpDispatchable": true, "recoveryPickable": true,
        "writeScope": ["src/ui/", "docs/"], "timeLimitSecs": 900, "maxTasksPerRun": null, "maxAttempts": 3
    });
    let mut boss = staff.clone();
    boss["canSupervise"] = json!(true);
    json!({
        "enforced": false,
        "rules": { "subtreeDispatch": true, "reviewerOutranks": false },
        "positions": [
            { "id": "pos.gm", "name": "总经理", "rank": 2, "badge": "purple", "grants": boss, "payMultiplierPct": 150, "sortOrder": 0,
              "duties": { "summary": "统筹", "items": ["拆任务"], "focusRoles": ["design"], "tags": ["统筹"] } },
            { "id": "pos_0123456789abcdef", "name": "前端工程师", "rank": 5, "badge": "teal", "grants": staff, "payMultiplierPct": 100, "sortOrder": 1,
              "duties": { "summary": "写界面", "items": [], "focusRoles": ["implement", "docs"], "tags": [] } }
        ],
        "departments": [{ "id": "dept_0000000000000001", "name": "前端部", "sortOrder": 0 }],
        "members": [
            { "agentId": "claude", "positionId": "pos.gm", "departmentId": null, "reportsTo": "~user", "personalDuty": "", "limits": {} },
            { "agentId": "codex", "positionId": "pos_0123456789abcdef", "departmentId": "dept_0000000000000001", "reportsTo": "claude",
              "personalDuty": "组件优先", "limits": { "writeScope": ["src/ui/"], "timeLimitSecs": 600, "maxTasksPerRun": 2 } }
        ]
    })
}

fn draft(value: &Value) -> Draft {
    serde_json::from_value(value.clone()).unwrap()
}

/// `sample()` with the value at a JSON pointer replaced (or added).
fn changed(pointer: &str, value: Value) -> Value {
    let mut sample = sample();
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    if key == "0" && sample.pointer(parent).is_none() {
        return changed(parent, json!([value])); // a list `sample()` leaves out
    }
    let parent = sample.pointer_mut(parent).unwrap();
    match parent {
        Value::Array(list) => {
            let index: usize = key.parse().unwrap();
            if index == list.len() { list.push(value) } else { list[index] = value }
        }
        other => other[key] = value,
    }
    sample
}

fn refused(value: &Value) -> Problem {
    draft(value).check().expect_err(&value.to_string())
}

fn stored(conn: &mut Connection, revision: i64, value: &Value) -> (Org, bool) {
    replace(conn, revision, draft(value)).unwrap()
}

// R1: T1 - version 10 adds the four tables and nothing else; every older object stays as it was.
#[test]
fn version_10_adds_exactly_the_four_tables() {
    let conn = Connection::open_in_memory().unwrap();
    db::run_migrations(&conn, steps_through(9)).unwrap();
    let before = objects(&conn);
    db::run_migrations(&conn, steps_through(10)).unwrap();
    let after = objects(&conn);
    assert!(before.is_subset(&after), "an older object changed: {:?}", before.difference(&after));
    let added: Vec<(&str, &str)> = after.difference(&before).map(|(kind, name, _)| (kind.as_str(), name.as_str())).collect();
    assert_eq!(
        added,
        [
            ("index", "sqlite_autoindex_org_departments_1"),
            ("index", "sqlite_autoindex_org_members_1"),
            ("index", "sqlite_autoindex_org_positions_1"),
            ("table", "org_departments"),
            ("table", "org_members"),
            ("table", "org_positions"),
            ("table", "org_settings"),
        ]
    );
}

// R1: T2 - after the upgrade: the five presets, nobody assigned, nothing enforced.
#[test]
fn the_upgrade_adds_five_positions_no_member_and_enforces_nothing() {
    let from = util::now_ms();
    let conn = at_version_10();
    let to = util::now_ms();
    let org = load(&conn).unwrap();
    assert!(!org.draft.enforced);
    assert_eq!(org.draft.rules, model::Rules { subtree_dispatch: false, reviewer_outranks: false });
    assert_eq!(org.revision, 1);
    assert!((from..=to).contains(&org.updated_at));
    assert!(org.draft.members.is_empty() && org.draft.departments.is_empty());
    let positions: Vec<(&str, &str, i64, i64)> =
        org.draft.positions.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.rank, p.pay_multiplier_pct)).collect();
    assert_eq!(
        positions,
        [
            ("pos.chairman", "董事长", 1, 100),
            ("pos.gm", "总经理", 2, 100),
            ("pos.director", "总监", 3, 100),
            ("pos.manager", "部门经理", 4, 100),
            ("pos.staff", "员工", 5, 100),
        ]
    );
    assert!(org.position_times.values().all(|t| t.created_at == org.updated_at && t.updated_at == org.updated_at));
    let presets: i64 = conn.query_row("SELECT count(*) FROM org_positions WHERE is_preset = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(presets, 5);
    // The presets pass the rules every later write has to pass, and need no trimming or sorting.
    let mut checked = org.draft.clone();
    checked.check().unwrap();
    assert_eq!(checked, org.draft);
}

// R1: T3 - running the step again changes nothing, not even after the user edited everything and
// deleted presets.
#[test]
fn the_step_is_reentrant_and_never_brings_a_deleted_preset_back() {
    let mut conn = at_version_10();
    let (schema, rows) = (objects(&conn), dump_all(&conn));
    store::up(&conn).unwrap();
    assert_eq!((objects(&conn), dump_all(&conn)), (schema.clone(), rows));

    stored(&mut conn, 1, &sample());
    let edited = dump_all(&conn);
    store::up(&conn).unwrap();
    assert_eq!((objects(&conn), dump_all(&conn)), (schema, edited));
}

// R1: T4 - a failing step leaves the version 9 database as it was.
#[test]
fn a_failing_step_leaves_version_9() {
    fn org_then_broken(conn: &Connection) -> rusqlite::Result<()> {
        store::up(conn)?;
        conn.execute_batch("THIS IS NOT SQL;")
    }
    let conn = Connection::open_in_memory().unwrap();
    db::run_migrations(&conn, steps_through(9)).unwrap();
    let before = objects(&conn);
    let broken = [db::Migration { version: 10, name: "organization", up: org_then_broken }];
    assert!(db::run_migrations(&conn, &broken).is_err());
    assert_eq!(db::user_version(&conn).unwrap(), 9);
    assert_eq!(objects(&conn), before);
}

// R1: T5 - opening a version 9 file takes a backup of it, upgrades it and keeps every older row.
#[test]
fn a_version_9_file_is_backed_up_and_keeps_its_rows() {
    let dir = util::test_dir("org-upgrade");
    let path = dir.join("history.db");
    let older = |conn: &Connection| -> Vec<Vec<String>> {
        ["sessions", "member_profiles", "world_ledger", "world_balances", "local_projects"].iter().map(|t| dump(conn, t)).collect()
    };
    let before = {
        let conn = Connection::open(&path).unwrap();
        db::run_migrations(&conn, steps_through(9)).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s9', '九', '/w', 'claude', 1, 1);
             INSERT INTO member_profiles (agent_id, display_name, created_at, updated_at) VALUES ('codex', '老码', 2, 2);
             INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
               VALUES ('salary:r:t', 'salary', 'codex', 100, 80, 20, 'r', 't', 1, 0, 1, 3, 20);
             INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at)
               VALUES ('0123456789ab', '/p', '/m', 4, 'h', 'READY', 4, 4);",
        )
        .unwrap();
        older(&conn)
    };
    assert!(before.iter().all(|rows| !rows.is_empty()), "{before:?}");
    let opened = db::open_database(&dir).unwrap();
    assert_eq!(opened.previous_version, Some(9));
    assert_eq!(opened.applied.first(), Some(&10));
    assert_eq!(older(&opened.conn), before);
    assert_eq!(load(&opened.conn).unwrap().draft.positions.len(), 5);
    let backup = db::backup_path(&path, 9);
    assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
    drop(opened);
    let copy = Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(db::user_version(&copy).unwrap(), 9);
    assert_eq!(older(&copy), before);
    assert!(!objects(&copy).iter().any(|(_, name, _)| name.starts_with("org_")), "the backup is the version 9 file");
}

/// The SQL without comments, and where each `CHECK (...)` starts and ends in it.
fn checks() -> (String, Vec<(usize, usize)>) {
    let sql: String = SCHEMA.lines().map(|line| line.split("--").next().unwrap()).collect::<Vec<_>>().join("\n");
    let found = sql
        .match_indices("CHECK (")
        .map(|(start, word)| {
            let mut depth = 1;
            let end = sql[start + word.len()..].char_indices().find_map(|(i, c)| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                (depth == 0).then_some(start + word.len() + i + 1)
            });
            (start, end.unwrap())
        })
        .collect();
    (sql, found)
}

// R1: T6 - every CHECK refuses something no other CHECK does: with the CHECK the row is refused,
// and with only that CHECK taken out of the DDL the same row is accepted. A CHECK that is added or
// removed later changes the count and fails here until its row is added or removed.
#[test]
fn every_check_refuses_a_row_of_its_own() {
    // In the order of the file: columns to change in a good row of `table`.
    let bad: [(&str, &str, &str); 23] = [
        ("org_settings", "id", "2"),
        ("org_settings", "enforced", "2"),
        ("org_settings", "rule_subtree_dispatch", "2"),
        ("org_settings", "rule_reviewer_outranks", "2"),
        ("org_settings", "revision", "0"),
        ("org_positions", "id", "''"),
        ("org_positions", "name", "''"),
        ("org_positions", "rank", "10"),
        ("org_positions", "badge", "''"),
        ("org_positions", "grants_json", "'[]'"),
        ("org_positions", "duties_json", "'[]'"),
        ("org_positions", "pay_multiplier_pct", "301"),
        ("org_positions", "is_preset", "2"),
        ("org_departments", "id", "''"),
        ("org_departments", "name", "''"),
        ("org_members", "agent_id", "''"),
        ("org_members", "reports_to", "'codex'"),
        ("org_members", "personal_duty", "printf('%0121d', 0)"),
        ("org_members", "limits_json", "'[]'"),
        // The other end of the ranges, and text that is no JSON at all.
        ("org_positions", "rank", "0"),
        ("org_positions", "pay_multiplier_pct", "49"),
        ("org_positions", "name", "printf('%025d', 0)"),
        ("org_members", "reports_to", "''"),
    ];
    let good = |table: &str| -> Vec<(&str, &str)> {
        match table {
            "org_settings" => {
                vec![
                    ("id", "1"),
                    ("enforced", "0"),
                    ("rule_subtree_dispatch", "0"),
                    ("rule_reviewer_outranks", "0"),
                    ("revision", "1"),
                    ("updated_at", "1"),
                ]
            }
            "org_positions" => vec![
                ("id", "'pos.x'"),
                ("name", "'x'"),
                ("rank", "1"),
                ("badge", "'gray'"),
                ("grants_json", "'{}'"),
                ("duties_json", "'{}'"),
                ("pay_multiplier_pct", "100"),
                ("sort_order", "0"),
                ("is_preset", "0"),
                ("created_at", "1"),
                ("updated_at", "1"),
            ],
            "org_departments" => vec![("id", "'dept_x'"), ("name", "'x'"), ("sort_order", "0"), ("created_at", "1"), ("updated_at", "1")],
            _ => vec![
                ("agent_id", "'codex'"),
                ("reports_to", "NULL"),
                ("personal_duty", "''"),
                ("limits_json", "'{}'"),
                ("created_at", "1"),
                ("updated_at", "1"),
            ],
        }
    };
    let insert = |table: &str, column: &str, value: &str| {
        let row = good(table);
        assert!(column.is_empty() || row.iter().any(|(name, _)| *name == column), "{table}.{column}");
        let names: Vec<&str> = row.iter().map(|(name, _)| *name).collect();
        let values: Vec<&str> = row.iter().map(|(name, good)| if *name == column { value } else { *good }).collect();
        format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), values.join(", "))
    };
    let run = |ddl: &str, statement: &str| {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(ddl).unwrap_or_else(|e| panic!("{e}: {ddl}"));
        conn.execute(statement, []).map_err(|e| e.to_string())
    };
    let (sql, found) = checks();
    assert_eq!(found.len(), 19, "every CHECK has its row, in the order of the file");
    for table in TABLES {
        assert_eq!(run(&sql, &insert(table, "", "")), Ok(1), "{table}: the good row");
    }
    for (i, (table, column, value)) in bad.iter().enumerate() {
        let statement = insert(table, column, value);
        let error = run(&sql, &statement).expect_err(&statement);
        assert!(error.contains("CHECK constraint failed"), "{statement}: {error}");
        if let Some((start, end)) = found.get(i) {
            let without = format!("{}{}", &sql[..*start], &sql[*end..]);
            assert_eq!(run(&without, &statement), Ok(1), "only {} refuses {statement}", &sql[*start..*end]);
        }
    }
}

// R1: T7 - deleting a position or a department leaves its members, without it.
#[test]
fn deleting_a_position_or_department_keeps_the_members() {
    let mut conn = at_version_10();
    stored(&mut conn, 1, &sample());
    conn.execute("DELETE FROM org_positions WHERE id = 'pos_0123456789abcdef'", []).unwrap();
    conn.execute("DELETE FROM org_departments", []).unwrap();
    let codex = load(&conn).unwrap().draft.members.into_iter().find(|m| m.agent_id == "codex").unwrap();
    assert_eq!((codex.position_id, codex.department_id, codex.reports_to.as_deref()), (None, None, Some("claude")));
    let error = conn.execute("UPDATE org_members SET position_id = 'pos.none'", []).unwrap_err().to_string();
    assert!(error.contains("FOREIGN KEY"), "{error}");
}

// R1: T8 - what is written is what is read, with the user's own position, grants and duties.
#[test]
fn an_organization_is_stored_and_read_back() {
    let mut conn = at_version_10();
    let (org, was_changed) = stored(&mut conn, 1, &sample());
    assert!(was_changed);
    assert_eq!(org.revision, 2);
    assert_eq!(serde_json::to_value(&org.draft).unwrap(), sample());
    assert_eq!(load(&conn).unwrap(), org);
    let presets: Vec<String> = dump(&conn, "org_positions").into_iter().filter(|row| row.contains("'pos.gm'")).collect();
    assert_eq!(presets.len(), 1);
    let flags: Vec<(String, i64)> = conn
        .prepare("SELECT id, is_preset FROM org_positions ORDER BY sort_order")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(flags, [("pos.gm".to_string(), 1), ("pos_0123456789abcdef".to_string(), 0)]);
}

// R9: the two lists are kept as written, absent and null alike are "no limit" and leave no key behind, so
// what was stored before there were lists keeps its bytes; an empty list is another thing.
#[test]
fn the_two_lists_are_stored_and_what_is_older_is_read() {
    let mut conn = at_version_10();
    let row = |conn: &Connection| -> String {
        conn.query_row("SELECT grants_json FROM org_positions WHERE id = 'pos.gm'", [], |r| r.get(0)).unwrap()
    };
    let (org, _) = stored(&mut conn, 1, &sample());
    assert!(org.draft.positions.iter().all(|p| p.grants.skills.is_none() && p.grants.mcp_tools.is_none()));
    let older = row(&conn);
    assert!(!older.contains("skills") && !older.contains("mcpTools"));
    let mut value = sample();
    value["positions"][0]["grants"]["skills"] = json!(null);
    let (org, was_changed) = stored(&mut conn, org.revision, &value);
    assert!(!was_changed && row(&conn) == older);
    value["positions"][0]["grants"]["skills"] = json!(["skill:global:b", "skill:workspace:a"]);
    value["positions"][0]["grants"]["mcpTools"] = json!([]);
    let (org, was_changed) = stored(&mut conn, org.revision, &value);
    assert!(was_changed);
    assert_eq!(serde_json::to_value(&org.draft).unwrap(), value);
    assert_eq!(load(&conn).unwrap(), org);
    value["positions"][0]["grants"]["skills"] = json!(["skill:global:b", "skill:global:b"]);
    assert_eq!(refused(&value).path, "positions[0].grants.skills[1]");
}

// R1: T9 - one revision for everything: a stale write is refused, a write without a change keeps
// the revision and the times, and only the rows that changed get a new time.
#[test]
fn the_revision_guards_every_write() {
    let mut conn = at_version_10();
    let (first, _) = stored(&mut conn, 1, &sample());
    // Put the times into the past, so that a new time is seen without waiting for the clock.
    for table in TABLES {
        conn.execute(&format!("UPDATE {table} SET updated_at = 5"), []).unwrap();
    }
    conn.execute_batch(
        "UPDATE org_positions SET created_at = 4; UPDATE org_departments SET created_at = 4; UPDATE org_members SET created_at = 4;",
    )
    .unwrap();
    let before = dump_all(&conn);
    for revision in [first.revision - 1, first.revision + 1] {
        for value in [sample(), changed("/rules/reviewerOutranks", json!(true))] {
            assert!(matches!(replace(&mut conn, revision, draft(&value)), Err(OrgError::RevisionConflict)), "{revision}");
        }
    }
    // The same content in another order, with spaces at the ends of a text.
    let mut same = changed("/positions/0/name", json!(" 总经理 "));
    same["positions"].as_array_mut().unwrap().reverse();
    same["members"].as_array_mut().unwrap().reverse();
    let (org, was_changed) = stored(&mut conn, first.revision, &same);
    assert_eq!((was_changed, org.revision), (false, first.revision));
    assert_eq!(dump_all(&conn), before);

    let (org, was_changed) = stored(&mut conn, first.revision, &changed("/members/1/personalDuty", json!("改了")));
    assert_eq!((was_changed, org.revision), (true, first.revision + 1));
    assert!(org.updated_at > 5);
    assert_eq!(org.member_times["codex"].created_at, 4);
    assert!(org.member_times["codex"].updated_at > 5);
    assert_eq!(org.member_times["claude"].updated_at, 5);
    assert!(org.position_times.values().chain(org.department_times.values()).all(|t| t.created_at == 4 && t.updated_at == 5));
}

// R1: T10 - a write that fails half way leaves all four tables as they were.
#[test]
fn a_failing_write_changes_nothing() {
    let mut conn = at_version_10();
    stored(&mut conn, 1, &sample());
    let before = dump_all(&conn);
    conn.execute_batch(
        "CREATE TEMP TRIGGER stop BEFORE INSERT ON org_members WHEN NEW.agent_id = 'codex' BEGIN SELECT RAISE(ABORT, 'stop'); END;",
    )
    .unwrap();
    let result = replace(&mut conn, 2, draft(&changed("/positions/0/rank", json!(3))));
    assert!(matches!(result, Err(OrgError::Sql(_))), "{result:?}");
    assert_eq!(dump_all(&conn), before);
}

// R1: T11 - each rule of the model, by the path the refusal names. The good end of each range is
// accepted, the first value past it refused.
#[test]
fn the_rules_name_the_field_they_refuse() {
    let long = |n: usize| json!("字".repeat(n));
    let many = |n: usize, value: Value| Value::Array(vec![value; n]);
    let folders = |n: usize| Value::Array((0..n).map(|i| json!(format!("d{i}/"))).collect());
    let numbered = |stem: &str, n: usize| Value::Array((0..n).map(|i| json!(format!("{stem}{i}"))).collect());
    // (pointer, accepted values, refused values, path when it is not the pointer itself)
    let cases: Vec<(&str, Vec<Value>, Vec<Value>, &str)> = vec![
        ("/positions/0/id", vec![json!("pos.staff")], vec![json!("pos.boss"), json!("pos_0123456789ABCDEF"), json!("pos_0123")], ""),
        ("/positions/0/name", vec![long(1), long(12)], vec![json!(""), json!("  "), long(13)], ""),
        ("/positions/0/rank", vec![json!(1), json!(9)], vec![json!(0), json!(10)], ""),
        ("/positions/0/badge", vec![json!("gold")], vec![json!("black"), json!("")], ""),
        ("/positions/0/payMultiplierPct", vec![json!(50), json!(300)], vec![json!(49), json!(301)], ""),
        ("/positions/0/sortOrder", vec![json!(-1)], vec![json!(9_007_199_254_740_992_i64)], ""),
        (
            "/positions/0/grants/roles",
            vec![json!([]), json!(["design", "docs"])],
            vec![json!(["docs", "design"]), json!(["docs", "docs"])],
            "",
        ),
        ("/positions/0/grants/writeScope", vec![json!([]), folders(20)], vec![folders(21)], ""),
        (
            "/positions/0/grants/writeScope/0",
            vec![json!("src/"), json!("src/界面 组件/"), json!(format!("{}/", "a".repeat(119)))],
            ["", "/", "src", "/src/", "../", "src/../", "./", "src//ui/", "src\\ui/", "C:/", "src/\u{200B}/", "src/\n/", " src/"]
                .iter()
                .map(|s| json!(s))
                .chain([json!(format!("{}/", "a".repeat(120)))])
                .collect(),
            "",
        ),
        ("/positions/0/grants/timeLimitSecs", vec![json!(null), json!(30), json!(7200)], vec![json!(29), json!(7201)], ""),
        ("/positions/0/grants/maxTasksPerRun", vec![json!(null), json!(1), json!(12)], vec![json!(0), json!(13)], ""),
        ("/positions/0/grants/maxAttempts", vec![json!(null), json!(1), json!(6)], vec![json!(0), json!(7)], ""),
        (
            "/positions/0/grants/skills",
            vec![json!(null), json!([]), numbered("skill:global:s", 100)],
            vec![numbered("skill:global:s", 101)],
            "",
        ),
        (
            "/positions/0/grants/skills/0",
            vec![json!("skill:workspace:skill_0123456789"), json!(format!("skill:global:{}", "a".repeat(107)))],
            [
                "",
                "skill",
                "skill:global",
                "skill:global:",
                "skill::a",
                "mcp:global:a",
                "skill:global:a:b",
                "skill:global:a\n",
                "skill:global:\u{200B}",
            ]
            .iter()
            .map(|s| json!(s))
            .chain([json!(format!("skill:global:{}", "a".repeat(108)))])
            .collect(),
            "",
        ),
        ("/positions/0/grants/mcpTools", vec![json!(null), json!([]), numbered("t", 32)], vec![numbered("t", 33)], ""),
        // A tool of another version is none of this one's business here; `diagnose` tells of it.
        (
            "/positions/0/grants/mcpTools/0",
            vec![json!("get_repo_map"), json!("not_here_2"), json!("a".repeat(64))],
            vec![json!(""), json!("a b"), json!("Get"), json!("mcp:x"), json!("工具"), json!("a".repeat(65))],
            "",
        ),
        ("/positions/0/duties/summary", vec![long(1), long(40)], vec![json!(""), long(41)], ""),
        ("/positions/0/duties/items", vec![json!([]), many(5, json!("事"))], vec![many(6, json!("事"))], ""),
        ("/positions/0/duties/items/0", vec![long(1), long(60)], vec![json!(""), long(61)], ""),
        ("/positions/0/duties/focusRoles", vec![json!([])], vec![json!(["verify", "implement"])], ""),
        ("/positions/0/duties/tags", vec![json!([]), many(8, json!("签"))], vec![many(9, json!("签"))], ""),
        ("/positions/0/duties/tags/0", vec![long(1), long(12)], vec![json!(""), long(13)], ""),
        ("/departments/0/name", vec![long(1), long(16)], vec![json!(""), long(17)], ""),
        ("/departments/0/sortOrder", vec![json!(7)], vec![json!(-9_007_199_254_740_992_i64)], ""),
        ("/members/0/agentId", vec![json!("a.b_c:d@e-1")], vec![json!(""), json!("~user"), json!("a b"), json!("a".repeat(129))], ""),
        ("/members/1/positionId", vec![json!(null), json!("pos.gm")], vec![json!("pos.staff")], ""),
        ("/members/1/departmentId", vec![json!(null)], vec![json!("dept_0000000000000002")], ""),
        // A superior without a row of its own is fine; the diagnostics (R2) warn about unknown ones.
        ("/members/1/reportsTo", vec![json!(null), json!("~user"), json!("gemini")], vec![json!("codex"), json!("user~"), json!("")], ""),
        ("/members/1/personalDuty", vec![json!(""), long(60)], vec![long(61)], ""),
        ("/members/1/limits/writeScope", vec![json!(["src/"])], vec![json!([]), folders(21)], ""),
        ("/members/1/limits/writeScope/0", vec![json!("docs/")], vec![json!("../")], ""),
        ("/members/1/limits/timeLimitSecs", vec![json!(30), json!(7200)], vec![json!(29), json!(7201)], ""),
        ("/members/1/limits/maxTasksPerRun", vec![json!(1), json!(12)], vec![json!(0), json!(13)], ""),
        // The second of two equal ids is named.
        ("/positions/1/id", vec![json!("pos_00000000000000ff")], vec![json!("pos.gm")], ""),
        ("/members/1/agentId", vec![json!("gemini")], vec![json!("claude")], "members[1].reportsTo"),
        ("/members/0/reportsTo", vec![json!("gemini")], vec![json!("codex")], ""),
        ("/positions", vec![], vec![json!([])], ""),
    ];
    for (pointer, accepted, rejected, path) in cases {
        for value in accepted {
            let mut good = changed(pointer, value.clone());
            // A member keeps a position that exists when the positions' ids are changed.
            if pointer.ends_with("/id") {
                good["members"] = json!([]);
            }
            draft(&good).check().unwrap_or_else(|e| panic!("{pointer} = {value}: {e:?}"));
        }
        let mut expected = String::new();
        for part in pointer[1..].split('/') {
            match part.parse::<usize>() {
                Ok(index) => expected.push_str(&format!("[{index}]")),
                Err(_) if expected.is_empty() => expected.push_str(part),
                Err(_) => expected.push_str(&format!(".{part}")),
            }
        }
        for value in rejected {
            let found = refused(&changed(pointer, value.clone()));
            assert_eq!(found.path, if path.is_empty() { &expected } else { path }, "{pointer} = {value}");
            assert!(!found.message.is_empty());
        }
    }
}

// R1: T12 - how many positions and departments there may be, and that ids are used once.
#[test]
fn counts_and_repeated_ids() {
    let list = |key: &str, count: usize| {
        let mut value = sample();
        let (prefix, first) = if key == "positions" { ("pos_", value[key][1].clone()) } else { ("dept_", value[key][0].clone()) };
        value["members"] = json!([]);
        value[key] = (0..count)
            .map(|i| {
                let mut entry = first.clone();
                entry["id"] = json!(format!("{prefix}{i:016x}"));
                entry["name"] = json!(format!("第{i}"));
                entry
            })
            .collect();
        value
    };
    for key in ["positions", "departments"] {
        draft(&list(key, 32)).check().unwrap();
        assert_eq!(refused(&list(key, 33)).path, key);
        let mut twice = list(key, 3);
        twice[key][2]["id"] = twice[key][0]["id"].clone();
        assert_eq!(refused(&twice).path, format!("{key}[2].id"));
    }
    draft(&list("departments", 0)).check().unwrap();
    let mut twice = sample();
    twice["members"][1] = twice["members"][0].clone();
    assert_eq!(refused(&twice).path, "members[1].agentId");
}

// R1: T13 - no reporting line leads back to itself, whatever its length; a long line is fine.
#[test]
fn reporting_lines_have_no_cycle() {
    let line = |links: &[(&str, &str)]| {
        let mut value = sample();
        value["members"] = links
            .iter()
            .map(|(id, to)| json!({ "agentId": id, "positionId": null, "departmentId": null, "reportsTo": to, "personalDuty": "", "limits": {} }))
            .collect();
        value
    };
    draft(&line(&[("a", "b"), ("b", "c"), ("c", "d"), ("d", "~user"), ("e", "b")])).check().unwrap();
    assert_eq!(refused(&line(&[("a", "b"), ("b", "a")])).path, "members[0].reportsTo");
    // "x" only leads into the circle; the first member of the circle is named.
    let found = refused(&line(&[("x", "a"), ("a", "b"), ("b", "c"), ("c", "a")]));
    assert_eq!((found.path.as_str(), found.message.as_str()), ("members[1].reportsTo", "汇报关系绕成了一圈"));
}

// R1: T14 - strict parsing: an unknown, missing or mistyped field is refused. In particular no
// position can be given one of the user's own gates.
#[test]
fn unknown_missing_and_mistyped_fields_are_refused() {
    let parse = |value: &Value| serde_json::from_value::<Draft>(value.clone()).map(|_| ()).map_err(|e| e.to_string());
    parse(&sample()).unwrap();
    for pointer in [
        "/approve",
        "/rules/skipReview",
        "/positions/0/isPreset",
        "/positions/0/grants/canApprovePlans",
        "/positions/0/grants/canGrantCommands",
        "/positions/0/duties/prompt",
        "/departments/0/head",
        "/positions/0/grants/plugins",
        "/members/0/rank",
        "/members/0/limits/maxAttempts",
    ] {
        let error = parse(&changed(pointer, json!(true))).expect_err(pointer);
        assert!(error.contains("unknown field"), "{pointer}: {error}");
    }
    for pointer in ["/positions/0/grants", "/positions/0/duties", "/positions/0", "/departments/0", "/rules", "/members/0", ""] {
        let fields: Vec<String> = sample().pointer(pointer).unwrap().as_object().unwrap().keys().cloned().collect();
        for field in fields {
            let mut value = sample();
            value.pointer_mut(pointer).unwrap().as_object_mut().unwrap().remove(&field);
            let error = parse(&value).expect_err(&format!("{pointer}/{field}"));
            assert!(error.contains("missing field"), "{pointer}/{field}: {error}");
        }
    }
    for (pointer, value) in [
        ("/positions/0/rank", json!(2.5)),
        ("/positions/0/rank", json!("2")),
        ("/positions/0/grants/canReview", json!(1)),
        ("/positions/0/grants/canReview", json!(null)),
        ("/positions/0/grants/roles", json!(["review"])),
        // Never read as "no limit".
        ("/positions/0/grants/skills", json!("all")),
        ("/positions/0/grants/skills", json!({})),
        ("/positions/0/grants/skills", json!(true)),
        ("/positions/0/grants/mcpTools", json!([1])),
        ("/positions/0/grants/mcpTools", json!([null])),
        ("/enforced", json!("true")),
    ] {
        assert!(parse(&changed(pointer, value.clone())).is_err(), "{pointer} = {value}");
    }
}

// R1: T15 - every text of the organization follows the shared text table (world/text_cases.json).
#[test]
fn texts_follow_the_shared_cases() {
    let table: Value = serde_json::from_str(include_str!("../world/text_cases.json")).unwrap();
    let cases = table["cases"].as_array().unwrap();
    assert!(cases.len() >= 80);
    let mut seen = [0; 2];
    for pointer in [
        "/positions/0/name",
        "/positions/0/duties/summary",
        "/positions/0/duties/items/0",
        "/positions/0/duties/tags/0",
        "/departments/0/name",
        "/members/0/personalDuty",
    ] {
        for case in cases {
            let input = case["input"].as_str().unwrap();
            // The table's lengths belong to other fields: take the cases about characters, short
            // enough for every field here.
            if input.chars().count() > 12 || !(case["value"].as_str().is_some_and(|v| !v.is_empty()) || case["error"] == "forbidden") {
                continue;
            }
            let mut draft = draft(&changed(pointer, json!(input)));
            let result = draft.check();
            if let Some(expected) = case["value"].as_str() {
                assert_eq!(result, Ok(()), "{pointer}: {}", case["name"]);
                let stored = serde_json::to_value(&draft).unwrap();
                assert_eq!(stored.pointer(pointer).unwrap(), expected, "{pointer}: {}", case["name"]);
                seen[0] += 1;
            } else {
                assert!(result.is_err_and(|e| e.message.contains("看不见")), "{pointer}: {}", case["name"]);
                seen[1] += 1;
            }
        }
    }
    assert!(seen.iter().all(|&n| n >= 60), "cases used: {seen:?}");
}

// R1: T16 - a column edited by hand into something else is an error, never a silent default.
#[test]
fn a_damaged_column_is_an_error() {
    for sql in [
        "UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'",
        "UPDATE org_positions SET grants_json = json_set(grants_json, '$.canApprovePlans', json('true')) WHERE id = 'pos.staff'",
        "UPDATE org_positions SET duties_json = '{}' WHERE id = 'pos.staff'",
        "INSERT INTO org_members (agent_id, limits_json, created_at, updated_at) VALUES ('codex', '{\"maxAttempts\":9}', 1, 1)",
    ] {
        let conn = at_version_10();
        load(&conn).unwrap();
        assert_eq!(conn.execute(sql, []).unwrap(), 1);
        assert!(load(&conn).is_err(), "{sql}");
    }
}

fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

// R1: T17 - nothing outside this folder reads the organization except the migration list, the route
// table (R2) and what starts a run, which writes it into the run's record and decides nothing by it (R3b:
// `orchestrator/org_stamp_tests.rs`). So with or without positions, enforced or not, the kernel does what
// it did. Payroll (R10) reads one column, the pay multiplier: it changes coins only, and none while nobody
// holds a position (`world/payroll_multiplier_tests.rs`). Dispatch (R5a) does decide by it, and only while
// it is enforced (`while_nothing_is_enforced_…` in `orchestrator/lineup_limits_tests.rs` and in
// `limits_flow_tests.rs`). A block that wires a caller (R5b, R8 …) adds its file here and brings the test
// that "not enforced" still changes nothing.
#[test]
fn nothing_else_reads_the_organization_yet() {
    const READERS: [&str; 55] = [
        "db.rs",
        "local/acc_lkr1r_tests.rs", // LKR1r: a dispatch by `@` while others read the folder; says its way only, reads no position
        "local/acclkr1s_tests.rs",  // ACCLKR1s: the same, checked by somebody else; says its way only, reads no position
        "local/lkr1s_tests.rs",     // LKR1s: what such a dispatch waits for, refuses and tells; says its way only, reads no position
        "local/read_guard_paths_tests.rs", // LKR1r: every path past a reader, `@` among them; says its way only, reads no position
        "mcp/limits_tests.rs",
        "mcp/tools.rs", // R3b: how a task came to its member; R9: P15
        "orchestrator/acc_r6b2_tests.rs",
        "orchestrator/acc_r7mr3_tests.rs",
        "orchestrator/acc_r7mr4_tests.rs",
        "orchestrator/acck16b_tests.rs", // K16: a direct dispatch whose first save fails or is refused, and what is undone
        "orchestrator/acck16d_tests.rs", // K16: the same while nothing is enforced, and when the organization cannot be read
        "orchestrator/approve.rs",       // R3b
        "orchestrator/ask_again_tests.rs",
        "orchestrator/batch_review.rs", // R6: P1, P2 and G2 before the review and before the merge; R6b2: under the lock
        "orchestrator/control_stop2d_tests.rs", // a stop before a task of the supervisor's tool: names that way in, reads no position
        "orchestrator/control_stop_tests.rs", // a stop before the task of a member named with `@`: names that way in, reads no position
        "orchestrator/direct_late_refusal_tests.rs", // K16: positions that narrow between the first check and the first save
        "orchestrator/dispatch.rs",     // R3b
        "orchestrator/entry_limits_tests.rs",
        "orchestrator/given.rs", // R5b: a member named with `@` or by the supervisor's tool, before anything is touched
        "orchestrator/limits_flow_tests.rs",
        "orchestrator/lineup.rs", // R5a: whom positions let take a task, for every list
        "orchestrator/lineup_limits_tests.rs",
        "orchestrator/mention.rs",      // R3b
        "orchestrator/open1b_tests.rs", // OPEN-1b: mid-run reassign, waiting-run changes, and post-revoke recovery
        "orchestrator/org_stamp_tests.rs",
        "orchestrator/passed_then_blocked_tests.rs",
        "orchestrator/plan_gate.rs", // R4: P1 before and during planning, the preview's list
        "orchestrator/plan_gate_fixture_tests.rs",
        "orchestrator/plan_gate_tests.rs",
        "orchestrator/planner.rs", // R4: the list a plan may use, who stands in as its planner; R8b: the notes in it
        "orchestrator/planner_tests.rs",
        "orchestrator/plans.rs", // R3b; R4: who may be routed to as the planner
        "orchestrator/position_accept_tests.rs",
        "orchestrator/position_flow_tests.rs",
        "orchestrator/position_limits.rs", // R7: what a member may deliver, how long and how often it tries
        "orchestrator/recovery.rs",        // R5b: why somebody is no offer for a task
        "orchestrator/recovery_matrix_tests.rs",
        "orchestrator/recovery_ops.rs", // R3b
        "orchestrator/review_gate_tests.rs",
        "orchestrator/shown.rs", // R5a: what of them a yes is for, and the refusal
        "orchestrator/skill_gate_tests.rs",
        "orchestrator/skill_use.rs",            // R9: P14
        "orchestrator/stages.rs",               // R4: P1 before the next stage's card
        "orchestrator/supervisor_fit_tests.rs", // OPEN-1: nobody is started for a supervisor who could not review it
        "orchestrator/teams.rs",                // R5b: whom the advice may suggest, and a template before its approval
        "orchestrator/worker_limits_tests.rs",  // R7: with nothing enforced a delivery, its time and its tries are as before
        "orchestrator/worker_prompt.rs",        // R8b: a member's own duties
        "orchestrator/worker_prompt_duty_tests.rs",
        "plan_routes.rs",    // R4: the pool and the rehearsal
        "repo/providers.rs", // R9: a new member whose id is another's but for case is refused; looks at the member list only
        "routes.rs",         // the route table; R4: P1 of a session's supervisor
        "world/payroll.rs",  // R10: the pay multiplier
        "world/payroll_multiplier_tests.rs",
    ];
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    assert!(files.len() > 100, "{}", files.len());
    let word = regex::Regex::new(r"\borg::|\borg_(settings|positions|departments|members)\b").unwrap();
    let mut readers: Vec<&str> =
        files.iter().filter(|(name, text)| !name.starts_with("org/") && word.is_match(text)).map(|(name, _)| name.as_str()).collect();
    readers.sort_unstable(); // a folder lists its files in no set order
    assert_eq!(readers, READERS);
}

// R1: T18 - the organization knows nothing of money: not one world table, and of `world::` only the
// text rules. It writes no log either (names and duties are the user's own words) and formats
// nothing with `{:?}`, which would put them into an error's text.
#[test]
fn the_organization_reads_no_wallet_and_logs_nothing() {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/org"), &mut files);
    files.retain(|(name, _)| !name.ends_with("tests.rs"));
    assert!(files.len() >= 5, "{}", files.len());
    let banned = regex::Regex::new(r"world_[a-z]+|member_(equipment|profiles)|logging|println|dbg!|:#?\?\}").unwrap();
    for (name, text) in &files {
        assert!(!banned.is_match(text), "{name}: {:?}", banned.find(text));
        for (at, _) in text.match_indices("world::") {
            assert!(text[at..].starts_with("world::validate"), "{name}: {}", text[at..].lines().next().unwrap());
        }
    }
}

// R2 acceptance, suggestion 3: a request read at an older revision is refused before anything is asked,
// so it can never be told about findings of an organization it did not see.
#[test]
fn an_outdated_request_is_refused_before_allow_is_asked() {
    let mut conn = at_version_10();
    stored(&mut conn, 1, &sample());
    let mut asked = false;
    let result = store::replace(&mut conn, 1, draft(&changed("/enforced", json!(true))), |_, _| {
        asked = true;
        Ok(())
    });
    assert!(matches!(result, Err(OrgError::RevisionConflict)) && !asked);
}

// R2 acceptance, suggestion 3: what `allow` was shown is what is replaced. No other connection to the
// file (the MCP process, a second kernel) can write between the two.
#[test]
fn nobody_writes_while_allow_decides() {
    let dir = util::test_dir("org-immediate");
    let mut conn = db::open_database(&dir).unwrap().conn;
    let other = Connection::open(dir.join("history.db")).unwrap();
    other.busy_timeout(std::time::Duration::ZERO).unwrap();
    let write = "UPDATE org_settings SET updated_at = updated_at";
    assert_eq!(other.execute(write, []).unwrap(), 1, "it can write before");
    let mut during = None;
    let result = store::replace(&mut conn, 1, draft(&sample()), |_, _| {
        during = Some(other.execute(write, []).map_err(|e| e.sqlite_error_code()));
        Ok(())
    });
    assert_eq!(during, Some(Err(Some(rusqlite::ErrorCode::DatabaseBusy))));
    assert!(result.is_ok_and(|(org, changed)| changed && org.revision == 2));
    assert_eq!(other.execute(write, []).unwrap(), 1, "and after");
}
