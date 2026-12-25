use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::Value;

use super::{Snapshot, take_snapshot, up};
use crate::db::{
    LATEST_SCHEMA_VERSION, MIGRATIONS, Migration, MigrationError, backup_path, configure, open_database, run_migrations, user_version,
};
use crate::util;
use crate::world::{ledger, payroll};

const WORLD_V9_OBJECTS: &[&str] = &[
    "index | sqlite_autoindex_world_decor_choice_1",
    "index | sqlite_autoindex_world_decor_choice_2",
    "index | sqlite_autoindex_world_milestones_1",
    "index | sqlite_autoindex_world_placements_1",
    "table | world_decor_choice",
    "table | world_layout_meta",
    "table | world_milestones",
    "table | world_placements",
    "table | world_quarantine",
];

fn migrated_to(version: i64) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    configure(&conn).unwrap();
    let steps: Vec<Migration> = MIGRATIONS.iter().filter(|m| m.version <= version).map(|m| Migration { ..*m }).collect();
    run_migrations(&conn, &steps).unwrap();
    conn
}

fn schema_map(conn: &Connection) -> BTreeMap<String, Option<String>> {
    let mut stmt = conn
        .prepare("SELECT type || ' | ' || name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_sequence' ORDER BY type, name")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).unwrap().map(Result::unwrap).collect()
}

fn rejected_with(result: rusqlite::Result<usize>, text: &str) {
    let error = result.expect_err("the statement must be rejected").to_string();
    assert!(error.contains(text), "{error}");
}

/// Seeds the fixed sample world into a version-8 database (v7 columns only).
fn seed_sample_v8(conn: &Connection) {
    type SalaryRow<'a> = (i64, &'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>, i64, i64, i64);
    type PurchaseRow<'a> = (i64, &'a str, Option<&'a str>, &'a str, i64, &'a str, &'a str);
    let base_ts: i64 = 1_700_000_000_000;
    let salaries: &[SalaryRow<'_>] = &[
        (1, "codex", "run_a", "t1", Some("s1"), Some("登录页"), 3, 0, 3),
        (2, "codex", "run_a", "t2", Some("s1"), Some("注册页"), 3, 1, 2),
        (3, "claude", "run_a", "t3", Some("s1"), Some("文档"), 1, 0, 1),
        (4, "codex", "run_b", "t1", Some("s2"), Some("接口"), 3, 0, 3),
        (5, "claude", "run_b", "t2", Some("s2"), Some("测试"), 2, 0, 2),
        (6, "gemini", "run_b", "t3", Some("s2"), Some("样式"), 3, 2, 1),
        (7, "codex", "run_c", "t1", Some("s3"), Some("缓存"), 3, 0, 3),
        (8, "claude", "run_c", "t2", Some("s3"), Some("日志"), 3, 0, 3),
        (9, "agent.x:y@z-1", "run_c", "t3", None, None, 2, 0, 2),
        (10, "codex", "run_d", "t1", Some("s4"), Some(r#"改 'A' 与 "B""#), 3, 0, 3),
        (11, "gemini", "run_d", "t2", Some("s4"), Some("迁移"), 3, 0, 3),
        (12, "claude", "run_d", "t3", Some("s4"), Some("复核"), 3, 1, 2),
    ];
    for &(id, agent, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier) in salaries {
        let gross = 100 * final_tier;
        let treasury = gross * 10 / 100;
        let member = gross - treasury;
        let key = format!("salary:{run_id}:{task_id}");
        conn.execute(
            "INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, created_at)
             VALUES (?, ?, 'salary', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, key, agent, gross, member, treasury, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, base_ts + id],
        )
        .unwrap();
    }

    let purchases: &[PurchaseRow<'_>] = &[
        (13, "req-old-0001", Some("codex"), "apparel.top.hoodie-blue", 200, "own_0000000000000001", "member:codex"),
        (14, "req-old-0002", Some("codex"), "apparel.head.cap-blue", 120, "own_0000000000000002", "member:codex"),
        (15, "req-old-0003", Some("claude"), "apparel.face.glasses-round", 220, "own_0000000000000003", "member:claude"),
        (16, "req-old-0004", None, "furniture.books", 100, "own_0000000000000004", "treasury"),
        (17, "req-old-0005", None, "furniture.books", 100, "own_0000000000000005", "treasury"),
        (18, "req-old-0006", Some("gemini"), "apparel.desk.duck-yellow", 70, "own_0000000000000006", "member:gemini"),
        (19, "req-old-0007", Some("agent.x:y@z-1"), "apparel.top.shirt-red", 120, "own_0000000000000007", "member:agent.x:y@z-1"),
    ];
    for &(id, req_id, agent, item_id, gross, owned_id, owner) in purchases {
        let (member_delta, treasury_delta, req_json) = match agent {
            Some(a) => (-gross, 0, format!(r#"{{"itemId":"{item_id}","payer":{{"kind":"member","agentId":"{a}"}}}}"#)),
            None => (0, -gross, format!(r#"{{"itemId":"{item_id}","payer":{{"kind":"treasury"}}}}"#)),
        };
        let key = format!("purchase:{req_id}");
        conn.execute(
            "INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES (?, ?, 'purchase', ?, ?, ?, ?, ?, ?, ?)",
            params![id, key, agent, gross, member_delta, treasury_delta, item_id, req_json, base_ts + id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, ?)",
            params![owned_id, item_id, owner, id, base_ts + id],
        )
        .unwrap();
    }

    let equipment: &[(&str, &str, &str, i64)] = &[
        ("codex", "top", "own_0000000000000001", 1),
        ("codex", "head", "own_0000000000000002", 2),
        ("claude", "face", "own_0000000000000003", 3),
        ("gemini", "desk", "own_0000000000000006", 4),
    ];
    for &(agent, slot, owned_id, idx) in equipment {
        conn.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES (?, ?, ?, ?)",
            params![agent, slot, owned_id, base_ts + idx],
        )
        .unwrap();
    }

    conn.execute(
        "INSERT INTO member_profiles (agent_id, display_name, tone_preset, catchphrase, revision, created_at, updated_at)
         VALUES ('codex', '老码', 'warm', '收到👌', 1, ?, ?)",
        params![base_ts + 1, base_ts + 1],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO member_profiles (agent_id, character_key, revision, created_at, updated_at)
         VALUES ('claude', 'character.female-b', 1, ?, ?)",
        params![base_ts + 2, base_ts + 2],
    )
    .unwrap();
    conn.execute("UPDATE world_profile SET display_name = '星星办公室' WHERE id = 1", []).unwrap();
    conn.execute("UPDATE sqlite_sequence SET seq = 1000 WHERE name = 'world_ledger'", []).unwrap();
}

fn build_sample_v8_file(dir: &Path) -> Snapshot {
    let path = dir.join("history.db");
    let conn = Connection::open(&path).unwrap();
    configure(&conn).unwrap();
    run_migrations(&conn, &MIGRATIONS[..8]).unwrap();
    assert_eq!(user_version(&conn).unwrap(), 8);
    seed_sample_v8(&conn);
    take_snapshot(&conn).unwrap()
}

fn member_profile_old_cols(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT quote(agent_id) || ',' || quote(display_name) || ',' || quote(character_key) || ',' ||
                    quote(tone_preset) || ',' || quote(tone_text) || ',' || quote(catchphrase) || ',' ||
                    quote(revision) || ',' || quote(created_at) || ',' || quote(updated_at)
             FROM member_profiles ORDER BY agent_id",
        )
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
}

fn world_profile_rows(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT quote(id) || ',' || quote(display_name) || ',' || quote(economy_started_at) || ',' ||
                    quote(revision) || ',' || quote(updated_at)
             FROM world_profile ORDER BY id",
        )
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
}

#[test]
fn version_n_adds_and_rebuilds_exactly_these_objects() {
    let v8 = migrated_to(8);
    let v9 = migrated_to(9);
    let before = schema_map(&v8);
    let after = schema_map(&v9);

    // No object disappears.
    let removed: Vec<&String> = before.keys().filter(|k| !after.contains_key(*k)).collect();
    assert!(removed.is_empty(), "removed objects: {removed:?}");

    // Added objects are exactly WORLD_V9_OBJECTS.
    let added: Vec<&str> = after.keys().filter(|k| !before.contains_key(*k)).map(String::as_str).collect();
    assert_eq!(added, WORLD_V9_OBJECTS);

    // Changed SQL is exactly the three tables.
    let changed: Vec<&str> = before.iter().filter_map(|(k, old_sql)| (after.get(k) != Some(old_sql)).then_some(k.as_str())).collect();
    assert_eq!(changed, vec!["table | member_equipment", "table | member_profiles", "table | world_ledger"]);

    // Recreated objects that must stay word-for-word identical to version 8.
    for key in [
        "table | world_owned_items",
        "index | world_ledger_agent",
        "index | world_ledger_run",
        "index | world_owned_owner",
        "trigger | world_ledger_no_update",
        "trigger | world_ledger_no_delete",
        "trigger | world_ledger_no_overwrite",
        "trigger | world_ledger_post",
    ] {
        assert_eq!(after.get(key), before.get(key), "{key} sql must be identical to version 8");
    }
}

#[test]
fn an_old_users_world_survives_the_upgrade_row_for_row() {
    let dir = util::test_dir("wk1-sample-upgrade");
    let path = dir.join("history.db");
    let before = build_sample_v8_file(&dir);
    let (profiles_before, world_before) = {
        let conn = Connection::open(&path).unwrap();
        (member_profile_old_cols(&conn), world_profile_rows(&conn))
    };

    let opened = open_database(&dir).unwrap();
    assert_eq!(opened.applied, (9..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let expected_backup = backup_path(&path, 8);
    assert_eq!(opened.backup.as_deref(), Some(expected_backup.as_path()));
    assert!(expected_backup.exists());
    {
        let bak = Connection::open(&expected_backup).unwrap();
        assert_eq!(user_version(&bak).unwrap(), 8);
        let bak_count: i64 = bak.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap();
        assert_eq!(bak_count, 19);
    }

    let after = take_snapshot(&opened.conn).unwrap();
    assert_eq!(after.ledger, before.ledger);
    assert_eq!(after.owned, before.owned);
    assert_eq!(after.equipment, before.equipment);
    assert_eq!(after.balances, before.balances);
    assert_eq!(after.sequence, Some(1000));
    assert_eq!(
        after.balances,
        vec!["'member:agent.x:y@z-1',60", "'member:claude',500", "'member:codex',940", "'member:gemini',290", "'treasury',80",]
    );

    type NewLedgerCols = (i64, String, i64, Option<i64>, Option<String>);
    let new_cols: Vec<NewLedgerCols> = opened
        .conn
        .prepare("SELECT id, kind, pay_multiplier_pct, treasury_pct, milestone_id FROM world_ledger ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(new_cols.len(), 19);
    for (id, kind, mult, pct, milestone) in new_cols {
        assert_eq!(mult, 100, "id {id}");
        assert_eq!(milestone, None, "id {id}");
        if kind == "salary" {
            assert_eq!(pct, Some(10), "salary id {id}");
        } else {
            assert_eq!(pct, None, "purchase id {id}");
        }
    }

    let quarantine_count: i64 = opened.conn.query_row("SELECT count(*) FROM world_quarantine", [], |r| r.get(0)).unwrap();
    assert_eq!(quarantine_count, 0);

    assert_eq!(member_profile_old_cols(&opened.conn), profiles_before);
    let profile_new_cols: Vec<(String, String, Option<String>)> = opened
        .conn
        .prepare("SELECT agent_id, habit, pinned_badge FROM member_profiles ORDER BY agent_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(profile_new_cols, vec![("claude".to_string(), "".to_string(), None), ("codex".to_string(), "".to_string(), None)]);
    assert_eq!(world_profile_rows(&opened.conn), world_before);
}

#[test]
fn after_the_upgrade_the_ledger_keeps_its_rules() {
    let dir = util::test_dir("wk1-ledger-rules");
    build_sample_v8_file(&dir);
    let conn = open_database(&dir).unwrap().conn;
    let balances_before = take_snapshot(&conn).unwrap().balances;

    // Duplicate entry_key is silently skipped under every conflict clause.
    for verb in ["INSERT", "INSERT OR IGNORE", "INSERT OR REPLACE"] {
        let changed = conn
            .execute(
                &format!(
                    "{verb} INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
                     VALUES ('salary:run_a:t1', 'salary', 'codex', 300, 270, 30, 'run_a', 't1', 3, 0, 3, 1, 10)"
                ),
                [],
            )
            .unwrap();
        assert_eq!(changed, 0, "{verb}");
    }
    assert_eq!(take_snapshot(&conn).unwrap().balances, balances_before);

    let dup = ledger::append(
        &conn,
        &ledger::NewEntry {
            entry_key: "salary:run_a:t1".into(),
            agent_id: Some("codex"),
            gross: 300,
            member_delta: 270,
            treasury_delta: 30,
            detail: ledger::Detail::Salary {
                run_id: "run_a",
                task_id: "t1",
                session_id: "s1",
                task_title: "登录页",
                base_tier: 3,
                rework_count: 0,
                final_tier: 3,
                pay_multiplier_pct: 100,
                treasury_pct: 10,
            },
            created_at: 1,
        },
    )
    .unwrap();
    assert_eq!(dup, None);

    // Append-only: UPDATE and DELETE are refused.
    rejected_with(conn.execute("UPDATE world_ledger SET gross = 1", []), "world_ledger is append-only");
    rejected_with(conn.execute("DELETE FROM world_ledger", []), "world_ledger is append-only");

    // Overdraft is refused and leaves no new row.
    rejected_with(
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:over-codex', 'purchase', 'codex', 941, -941, 0, 'apparel.top.hoodie-blue', '{}', 1)",
            [],
        ),
        "world balance cannot go negative",
    );
    rejected_with(
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:over-treasury', 'purchase', NULL, 81, 0, -81, 'furniture.books', '{}', 1)",
            [],
        ),
        "world balance cannot go negative",
    );
    let count: i64 = conn.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 19);

    // Foreign key on world_owned_items is active.
    rejected_with(
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_missing_fk', 'x', 'treasury', 9999, 1)",
            [],
        ),
        "FOREIGN KEY constraint failed",
    );

    // Next salary gets id 1001 and records the share it was split with (payroll::TREASURY_PERCENT); purchase gets NULL treasury_pct.
    let new_salary = ledger::append(
        &conn,
        &ledger::NewEntry {
            entry_key: "salary:run_e:t1".into(),
            agent_id: Some("codex"),
            gross: 100,
            member_delta: 80,
            treasury_delta: 20,
            detail: ledger::Detail::Salary {
                run_id: "run_e",
                task_id: "t1",
                session_id: "s5",
                task_title: "新任务",
                base_tier: 1,
                rework_count: 0,
                final_tier: 1,
                pay_multiplier_pct: 100,
                treasury_pct: payroll::TREASURY_PERCENT,
            },
            created_at: 2,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(new_salary.id, 1001);
    let salary_pct: Option<i64> =
        conn.query_row("SELECT treasury_pct FROM world_ledger WHERE id = ?", [new_salary.id], |r| r.get(0)).unwrap();
    assert_eq!(salary_pct, Some(payroll::TREASURY_PERCENT));

    let new_purchase = ledger::append(
        &conn,
        &ledger::NewEntry {
            entry_key: "purchase:req-new-check".into(),
            agent_id: Some("codex"),
            gross: 50,
            member_delta: -50,
            treasury_delta: 0,
            detail: ledger::Detail::Purchase { item_id: "apparel.desk.duck-yellow", request_json: "{}" },
            created_at: 3,
        },
    )
    .unwrap()
    .unwrap();
    let purchase_pct: Option<i64> =
        conn.query_row("SELECT treasury_pct FROM world_ledger WHERE id = ?", [new_purchase.id], |r| r.get(0)).unwrap();
    assert_eq!(purchase_pct, None);
}

#[test]
fn bonus_and_reward_entries_follow_their_checks() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    // Accepted: bonus
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at)
         VALUES ('bonus:delivery-1', 'bonus', NULL, 200, 0, 200, 'delivery-1', 1)",
        [],
    )
    .unwrap();
    let treasury: i64 = conn.query_row("SELECT balance FROM world_balances WHERE account = 'treasury'", [], |r| r.get(0)).unwrap();
    assert_eq!(treasury, 200);

    // Accepted: reward (member) and a second reward for the same milestone_id
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
         VALUES ('milestone:delivery-100:reward:codex', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', 'delivery-100', 2)",
        [],
    )
    .unwrap();
    let codex: i64 = conn.query_row("SELECT balance FROM world_balances WHERE account = 'member:codex'", [], |r| r.get(0)).unwrap();
    assert_eq!(codex, 0);
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
         VALUES ('milestone:delivery-100:reward:treasury', 'reward', NULL, 100, 0, 0, 'furniture.books', 'delivery-100', 3)",
        [],
    )
    .unwrap();

    // Accepted: salary with pay_multiplier_pct 50 and 300, treasury_pct 0, 20, 100
    for (idx, (mult, pct)) in [(50, 0), (300, 20), (100, 100)].into_iter().enumerate() {
        let t = 100 * pct / 100;
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, pay_multiplier_pct, treasury_pct)
             VALUES (?, 'salary', 'codex', 100, ?, ?, 'r', ?, 1, 0, 1, 4, ?, ?)",
            params![format!("salary:ok:{idx}"), 100 - t, t, format!("t{idx}"), mult, pct],
        )
        .unwrap();
    }

    // Rejected cases
    let bad_sqls = [
        // bonus with agent_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at) VALUES ('b1', 'bonus', 'codex', 200, 0, 200, 'm1', 1)",
        // bonus without milestone_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at) VALUES ('b2', 'bonus', NULL, 200, 0, 200, NULL, 1)",
        // bonus with item_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at) VALUES ('b3', 'bonus', NULL, 200, 0, 200, 'furniture.books', 'm1', 1)",
        // bonus with member_delta 10
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at) VALUES ('b4', 'bonus', NULL, 200, 10, 190, 'm1', 1)",
        // bonus with gross 0
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at) VALUES ('b5', 'bonus', NULL, 0, 0, 0, 'm1', 1)",
        // reward without item_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at) VALUES ('r1', 'reward', 'codex', 70, 0, 0, NULL, 'm1', 1)",
        // reward without milestone_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at) VALUES ('r2', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', NULL, 1)",
        // reward with treasury_delta -70
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at) VALUES ('r3', 'reward', NULL, 70, 0, -70, 'furniture.books', 'm1', 1)",
        // salary with milestone_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct, milestone_id) VALUES ('s1', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1, 10, 'm1')",
        // purchase with milestone_id
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at, milestone_id) VALUES ('p1', 'purchase', NULL, 10, 0, -10, 'furniture.books', '{}', 1, 'm1')",
        // purchase with pay_multiplier_pct 150
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at, pay_multiplier_pct) VALUES ('p2', 'purchase', NULL, 10, 0, -10, 'furniture.books', '{}', 1, 150)",
        // salary with pay_multiplier_pct 49 or 301
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, pay_multiplier_pct, treasury_pct) VALUES ('s2', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1, 49, 10)",
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, pay_multiplier_pct, treasury_pct) VALUES ('s3', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1, 301, 10)",
        // salary with treasury_pct -1, 101, NULL
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct) VALUES ('s4', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1, -1)",
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct) VALUES ('s5', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1, 101)",
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at) VALUES ('s6', 'salary', 'codex', 100, 90, 10, 'r', 't', 1, 0, 1, 1)",
        // purchase, bonus, reward with treasury_pct 10
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at, treasury_pct) VALUES ('p3', 'purchase', NULL, 10, 0, -10, 'furniture.books', '{}', 1, 10)",
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, milestone_id, created_at, treasury_pct) VALUES ('b6', 'bonus', NULL, 100, 0, 100, 'm1', 1, 10)",
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at, treasury_pct) VALUES ('r4', 'reward', 'codex', 70, 0, 0, 'apparel.desk.duck-yellow', 'm1', 1, 10)",
        // unknown kind 'grant'
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, created_at) VALUES ('g1', 'grant', NULL, 100, 0, 100, 1)",
    ];
    for sql in bad_sqls {
        rejected_with(conn.execute(sql, []), "CHECK constraint failed");
    }
}

#[test]
fn equipment_takes_the_nine_slots_and_nothing_else() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
         VALUES ('salary:r:t', 'salary', 'codex', 300, 270, 30, 'r', 't', 3, 0, 3, 1, 10)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
         VALUES ('purchase:p1', 'purchase', 'codex', 100, -100, 0, 'apparel.top.hoodie-blue', '{}', 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000001', 'apparel.top.hoodie-blue', 'member:codex', 2, 2)",
        [],
    )
    .unwrap();
    for slot in ["top", "bottom", "head", "face", "desk", "hand", "chair", "monitor", "deskset"] {
        conn.execute(
            "INSERT OR REPLACE INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
            [slot],
        )
        .unwrap();
    }
    for slot in ["accessory", "character", "", "Hand"] {
        rejected_with(
            conn.execute(
                "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
                [slot],
            ),
            "CHECK constraint failed",
        );
    }
}

#[test]
fn the_new_tables_hold_their_rules() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    conn.execute(
        "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, milestone_id, created_at)
         VALUES ('milestone:m1:reward:treasury', 'reward', NULL, 100, 0, 0, 'furniture.books', 'm1', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000001', 'furniture.books', 'treasury', 1, 1)",
        [],
    )
    .unwrap();

    // world_placements
    rejected_with(conn.execute("INSERT INTO world_placements VALUES ('own_0000000000000001', 30, 0, 0, 1)", []), "CHECK constraint failed");
    rejected_with(conn.execute("INSERT INTO world_placements VALUES ('own_0000000000000001', 0, 28, 0, 1)", []), "CHECK constraint failed");
    rejected_with(conn.execute("INSERT INTO world_placements VALUES ('own_0000000000000001', 0, 0, 45, 1)", []), "CHECK constraint failed");
    rejected_with(conn.execute("INSERT INTO world_placements VALUES ('own_missing', 0, 0, 0, 1)", []), "FOREIGN KEY constraint failed");
    conn.execute("INSERT INTO world_placements VALUES ('own_0000000000000001', 29, 27, 270, 1)", []).unwrap();

    // world_decor_choice
    rejected_with(
        conn.execute("INSERT INTO world_decor_choice VALUES ('ceiling', 'own_0000000000000001', 1)", []),
        "CHECK constraint failed",
    );
    conn.execute("INSERT INTO world_decor_choice VALUES ('floor', 'own_0000000000000001', 1)", []).unwrap();
    rejected_with(
        conn.execute("INSERT INTO world_decor_choice VALUES ('wall', 'own_0000000000000001', 1)", []),
        "UNIQUE constraint failed",
    );

    // world_milestones
    conn.execute("INSERT INTO world_milestones (milestone_id, agent_id, achieved_at, backfilled) VALUES ('m1', '', 1, 0)", []).unwrap();
    rejected_with(
        conn.execute("INSERT INTO world_milestones (milestone_id, agent_id, achieved_at, backfilled) VALUES ('m1', '', 2, 0)", []),
        "UNIQUE constraint failed",
    );
    rejected_with(
        conn.execute("INSERT INTO world_milestones (milestone_id, agent_id, achieved_at, backfilled) VALUES ('m2', '', 1, 2)", []),
        "CHECK constraint failed",
    );

    // world_layout_meta
    rejected_with(conn.execute("INSERT INTO world_layout_meta VALUES (2, 0)", []), "CHECK constraint failed");
}

#[test]
fn running_the_step_again_changes_nothing() {
    let dir = util::test_dir("wk1-reentrant");
    build_sample_v8_file(&dir);
    let conn = open_database(&dir).unwrap().conn;
    let schema_before = schema_map(&conn);
    let snap_before = take_snapshot(&conn).unwrap();
    let rootpages = |c: &Connection| -> Vec<(String, i64)> {
        c.prepare("SELECT name, rootpage FROM sqlite_master WHERE name IN ('world_ledger', 'world_owned_items', 'member_equipment') ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let pages_before = rootpages(&conn);

    up(&conn).unwrap();

    assert_eq!(schema_map(&conn), schema_before);
    let snap_after = take_snapshot(&conn).unwrap();
    assert_eq!(snap_after.ledger, snap_before.ledger);
    assert_eq!(snap_after.owned, snap_before.owned);
    assert_eq!(snap_after.equipment, snap_before.equipment);
    assert_eq!(snap_after.balances, snap_before.balances);
    assert_eq!(snap_after.sequence, snap_before.sequence);
    assert_eq!(rootpages(&conn), pages_before);
}

#[test]
fn a_failing_step_leaves_the_previous_version_and_its_data() {
    let dir = util::test_dir("wk1-failing-step");
    let path = dir.join("history.db");
    let snap_before = build_sample_v8_file(&dir);
    let conn = Connection::open(&path).unwrap();
    configure(&conn).unwrap();
    let schema_before = schema_map(&conn);

    fn failing_v9(conn: &Connection) -> rusqlite::Result<()> {
        up(conn)?;
        conn.execute_batch("INSERT INTO no_such_table VALUES (1);")
    }
    let broken_steps = [Migration { version: 9, name: "world_layout_and_ledger_rebuild", up: failing_v9 }];
    let err = run_migrations(&conn, &broken_steps).unwrap_err();
    assert!(matches!(err, MigrationError::Sql { version: 9, .. }), "{err}");
    assert_eq!(user_version(&conn).unwrap(), 8);
    assert_eq!(schema_map(&conn), schema_before);
    let snap_after_fail = take_snapshot(&conn).unwrap();
    assert_eq!(snap_after_fail.ledger, snap_before.ledger);
    assert_eq!(snap_after_fail.owned, snap_before.owned);
    assert_eq!(snap_after_fail.equipment, snap_before.equipment);
    assert_eq!(snap_after_fail.balances, snap_before.balances);
    assert_eq!(snap_after_fail.sequence, snap_before.sequence);

    // Real step 9 migration still succeeds afterwards.
    let applied = run_migrations(&conn, &MIGRATIONS[..9]).unwrap();
    assert_eq!(applied, vec![9]);
    assert_eq!(user_version(&conn).unwrap(), 9);
}

#[test]
fn a_table_that_refers_to_the_rebuilt_tables_stops_the_upgrade() {
    let dir = util::test_dir("wk1-extra-ref");
    let path = dir.join("history.db");
    let snap_before = build_sample_v8_file(&dir);
    let conn = Connection::open(&path).unwrap();
    configure(&conn).unwrap();
    conn.execute_batch("CREATE TABLE extra (x TEXT REFERENCES world_owned_items(id));").unwrap();

    let err = run_migrations(&conn, MIGRATIONS).unwrap_err().to_string();
    assert!(err.contains("extra"), "{err}");
    assert_eq!(user_version(&conn).unwrap(), 8);
    let snap_after = take_snapshot(&conn).unwrap();
    assert_eq!(snap_after.ledger, snap_before.ledger);
    assert_eq!(snap_after.owned, snap_before.owned);
    assert_eq!(snap_after.equipment, snap_before.equipment);
    assert_eq!(snap_after.balances, snap_before.balances);
    assert_eq!(snap_after.sequence, snap_before.sequence);
}

#[test]
fn broken_child_rows_are_quarantined_and_the_rest_upgrades() {
    let dir = util::test_dir("wk1-quarantine");
    let path = dir.join("history.db");
    let good = build_sample_v8_file(&dir);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES ('own_00000000000000bb', 'furniture.books', 'treasury', 999, 2)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('gemini', 'face', 'own_missing', 3)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('gemini', 'head', 'own_00000000000000bb', 4)",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }

    let opened = open_database(&dir).unwrap();
    assert_eq!(user_version(&opened.conn).unwrap(), LATEST_SCHEMA_VERSION);
    let q: Vec<(String, String, String)> = opened
        .conn
        .prepare("SELECT source_table, row_json, reason FROM world_quarantine ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(q.len(), 3);
    assert_eq!((q[0].0.as_str(), q[0].2.as_str()), ("member_equipment", "owned item missing"));
    assert_eq!(
        serde_json::from_str::<Value>(&q[0].1).unwrap(),
        serde_json::json!({"agent_id": "'gemini'", "slot": "'face'", "owned_id": "'own_missing'", "equipped_at": "3"})
    );
    assert_eq!((q[1].0.as_str(), q[1].2.as_str()), ("member_equipment", "owned item quarantined"));
    assert_eq!(
        serde_json::from_str::<Value>(&q[1].1).unwrap(),
        serde_json::json!({"agent_id": "'gemini'", "slot": "'head'", "owned_id": "'own_00000000000000bb'", "equipped_at": "4"})
    );
    assert_eq!((q[2].0.as_str(), q[2].2.as_str()), ("world_owned_items", "ledger entry missing"));
    assert_eq!(
        serde_json::from_str::<Value>(&q[2].1).unwrap(),
        serde_json::json!({"id": "'own_00000000000000bb'", "item_id": "'furniture.books'", "owner": "'treasury'", "ledger_id": "999", "acquired_at": "2"})
    );

    let after = take_snapshot(&opened.conn).unwrap();
    assert_eq!(after.ledger, good.ledger);
    assert_eq!(after.balances, good.balances);
    assert_eq!(after.owned, good.owned);
    assert_eq!(after.equipment, good.equipment);
    let fk_count: usize =
        opened.conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().count();
    assert_eq!(fk_count, 0);
}

#[test]
fn a_clean_database_quarantines_nothing() {
    let dir = util::test_dir("wk1-clean-quarantine");
    build_sample_v8_file(&dir);
    let opened = open_database(&dir).unwrap();
    let count: i64 = opened.conn.query_row("SELECT count(*) FROM world_quarantine", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 0);
}

#[test]
fn items_without_an_id_are_handled() {
    let dir = util::test_dir("wk1-null-id");
    let path = dir.join("history.db");
    let good = build_sample_v8_file(&dir);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES (NULL, 'furniture.radio', 'treasury', 998, 5)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES (NULL, 'furniture.plant-small', 'treasury', 3, 6)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('gemini', 'face', 'own_missing', 3)",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }

    let opened = open_database(&dir).unwrap();
    assert_eq!(user_version(&opened.conn).unwrap(), LATEST_SCHEMA_VERSION);
    let q: Vec<(String, String, String)> = opened
        .conn
        .prepare("SELECT source_table, row_json, reason FROM world_quarantine ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(q.len(), 2);
    assert_eq!((q[0].0.as_str(), q[0].2.as_str()), ("member_equipment", "owned item missing"));
    assert_eq!((q[1].0.as_str(), q[1].2.as_str()), ("world_owned_items", "ledger entry missing"));
    assert_eq!(serde_json::from_str::<Value>(&q[1].1).unwrap()["id"], "NULL");

    // The NULL-id item referencing existing ledger_id 3 stays in world_owned_items unchanged.
    let kept: (String, String, i64) = opened
        .conn
        .query_row("SELECT quote(id), item_id, ledger_id FROM world_owned_items WHERE ledger_id = 3", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(kept, ("NULL".to_string(), "furniture.plant-small".to_string(), 3));
    assert_eq!(take_snapshot(&opened.conn).unwrap().ledger, good.ledger);
}

#[test]
fn a_row_with_a_blob_is_quarantined_too() {
    let dir = util::test_dir("wk1-blob");
    let path = dir.join("history.db");
    let good = build_sample_v8_file(&dir);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
             VALUES ('own_00000000000000cc', X'00ff', 'treasury', 997, 7)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('gemini', 'head', 'own_blob', X'0102')",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }

    let opened = open_database(&dir).unwrap();
    assert_eq!(user_version(&opened.conn).unwrap(), LATEST_SCHEMA_VERSION);
    let q: Vec<(String, String)> = opened
        .conn
        .prepare("SELECT source_table, row_json FROM world_quarantine ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(q.len(), 2);
    assert_eq!(q[0].0, "member_equipment");
    assert_eq!(serde_json::from_str::<Value>(&q[0].1).unwrap()["equipped_at"], "X'0102'");
    assert_eq!(q[1].0, "world_owned_items");
    assert_eq!(serde_json::from_str::<Value>(&q[1].1).unwrap()["item_id"], "X'00FF'");

    let after = take_snapshot(&opened.conn).unwrap();
    assert_eq!(after.ledger, good.ledger);
    assert_eq!(after.owned, good.owned);
    assert_eq!(after.equipment, good.equipment);
    assert_eq!(after.balances, good.balances);
}

#[test]
fn a_half_rebuilt_database_is_refused() {
    let conn = migrated_to(8);
    conn.execute_batch("ALTER TABLE world_ledger ADD COLUMN pay_multiplier_pct INTEGER NOT NULL DEFAULT 100;").unwrap();
    let err = up(&conn).unwrap_err().to_string();
    assert!(err.contains("只有一张是新结构"), "{err}");
}
