//! Salaries times the pay multiplier of the member's position (ruling Q5): the amounts, which
//! multiplier counts, that each salary is still paid exactly once, and that coins decide nothing.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};

use super::tests::{
    FIRST, FIRST_CLEAN, HIGH, LOW, MEDIUM, attempt, back_pay_now, count, merged, one_task, save, session, store_merged_unpaid,
};
use super::tests::{task, with_session};
use super::*;
use crate::orchestrator::runs;
use crate::org::{model, store};
use crate::util;

/// Gives `agent` the preset position "staff" with `pct`, the way `PUT /api/org` stores it.
fn assign(conn: &mut Connection, agent: &str, pct: i64) {
    let org = store::load(conn).unwrap();
    let mut draft = org.draft;
    draft.positions.iter_mut().find(|p| p.id == "pos.staff").unwrap().pay_multiplier_pct = pct;
    draft.members.retain(|m| m.agent_id != agent);
    draft.members.push(model::Member {
        agent_id: agent.into(),
        position_id: Some("pos.staff".into()),
        department_id: None,
        reports_to: None,
        personal_duty: String::new(),
        limits: Default::default(),
    });
    store::replace(conn, org.revision, draft, |_, _| Ok(())).unwrap();
}

/// Every salary as (key, gross, member, treasury, multiplier, treasury percent).
type Paid = (String, i64, i64, i64, i64, i64);
fn paid(conn: &Connection) -> Vec<Paid> {
    conn.prepare(
        "SELECT entry_key, gross, member_delta, treasury_delta, pay_multiplier_pct, treasury_pct FROM world_ledger WHERE kind = 'salary' ORDER BY id",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// Every column of every ledger row but the time, as text.
fn dump(conn: &Connection) -> Vec<String> {
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('world_ledger') WHERE name <> 'created_at' ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let all = columns.iter().map(|c| format!("'{c}=' || quote({c})")).collect::<Vec<_>>().join(" || ' ' || ");
    conn.prepare(&format!("SELECT {all} FROM world_ledger ORDER BY id"))
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// One run with a task of each tier, all delivered by `agent`.
fn three_tiers(session: &str, agent: &str) -> Value {
    merged(
        session,
        vec![task("t1", LOW), task("t2", MEDIUM), task("t3", HIGH)],
        ["t1", "t2", "t3"].map(|t| attempt(t, 0, agent, "passed")).to_vec(),
    )
}

/// (multiplier, tier, gross, member, treasury), written out: the treasury's 20% is rounded down and
/// the member gets the rest.
const TABLE: [(i64, i64, i64, i64, i64); 21] = [
    (50, 1, 50, 40, 10),
    (50, 2, 100, 80, 20),
    (50, 3, 150, 120, 30),
    (51, 1, 51, 41, 10),
    (51, 2, 102, 82, 20),
    (51, 3, 153, 123, 30),
    (100, 1, 100, 80, 20),
    (100, 2, 200, 160, 40),
    (100, 3, 300, 240, 60),
    (137, 1, 137, 110, 27),
    (137, 2, 274, 220, 54),
    (137, 3, 411, 329, 82),
    (149, 1, 149, 120, 29),
    (149, 2, 298, 239, 59),
    (149, 3, 447, 358, 89),
    (299, 1, 299, 240, 59),
    (299, 2, 598, 479, 119),
    (299, 3, 897, 718, 179),
    (300, 1, 300, 240, 60),
    (300, 2, 600, 480, 120),
    (300, 3, 900, 720, 180),
];

// The number a user sees beside a member is the one that is paid, however the member's id was written in the row, and
// it stays the same when a save puts the row right. Of two rows it is the one the page shows.
#[test]
fn an_old_row_is_paid_as_the_page_shows_it() {
    let multiplier = |rows: &[(&str, Option<&str>)], id: &str| {
        let conn = util::test_conn("world-multiplier-old-row");
        conn.execute_batch(
            "UPDATE org_positions SET pay_multiplier_pct = 300 WHERE id = 'pos.staff'; UPDATE org_positions SET pay_multiplier_pct = 150 WHERE id = 'pos.gm'",
        )
        .unwrap();
        for (agent, position) in rows {
            let sql = "INSERT INTO org_members (agent_id, position_id, limits_json, created_at, updated_at) VALUES (?1, ?2, '{}', 1, 1)";
            conn.execute(sql, rusqlite::params![agent, position]).unwrap();
        }
        let shown = crate::org::known::settled(&store::load(&conn).unwrap().draft, &[id]);
        let held = shown.members.iter().find(|m| m.agent_id == id).and_then(|m| m.position_id.clone());
        let page = shown.positions.iter().find(|p| Some(&p.id) == held.as_ref()).map_or(100, |p| p.pay_multiplier_pct);
        let session = session(&conn);
        save(&conn, "run_o", &three_tiers(&session, id));
        let paid: Vec<i64> = paid(&conn).into_iter().map(|p| p.4).collect();
        assert_eq!(paid, [page; 3], "{rows:?}");
        page
    };
    let (staff, gm) = (Some("pos.staff"), Some("pos.gm"));
    for spelled in ["qwen", "Qwen", "QWEN", " qwen "] {
        assert_eq!(multiplier(&[(spelled, staff)], "qwen"), 300, "{spelled}");
    }
    assert_eq!(multiplier(&[("Qwen", staff), ("qwen", None)], "qwen"), 300);
    assert_eq!(multiplier(&[("Qwen", staff), ("qwen", gm)], "qwen"), 150);
    assert_eq!(multiplier(&[("codex", staff)], "qwen"), 100);
}

#[test]
fn every_multiplier_pays_its_amounts_and_loses_no_coin() {
    for (pct, tier, gross, member, treasury) in TABLE {
        assert_eq!(gross_of(tier, pct), gross, "tier {tier} at {pct}%");
        assert_eq!(split(gross, TREASURY_PERCENT), Amounts { gross, member, treasury }, "tier {tier} at {pct}%");
    }
    for pct in 50..=300 {
        for tier in 1..=3 {
            let pay = split(gross_of(tier, pct), TREASURY_PERCENT);
            assert_eq!(pay.gross, tier * pct, "tier {tier} at {pct}%");
            assert_eq!(pay.member + pay.treasury, pay.gross, "tier {tier} at {pct}%");
            assert!(pay.treasury * 5 <= pay.gross && pay.gross < (pay.treasury + 1) * 5, "tier {tier} at {pct}%: rounded down");
        }
    }
    // An amount no salary has still splits without overflow.
    assert_eq!(split(i64::MAX, 100), Amounts { gross: i64::MAX, member: 0, treasury: i64::MAX });
}

#[test]
fn a_salary_is_paid_and_booked_with_the_multiplier_of_the_position() {
    for pcts in TABLE.chunks(3) {
        let pct = pcts[0].0;
        // Positions being enforced or not makes no difference: the multiplier is no permission.
        for enforced in [0, 1] {
            let mut conn = util::test_conn("world-multiplier-paid");
            let session = session(&conn);
            assign(&mut conn, "codex", pct);
            conn.execute("UPDATE org_settings SET enforced = ?", [enforced]).unwrap();
            save(&conn, "run_m", &three_tiers(&session, "codex"));
            let expected: Vec<Paid> = pcts
                .iter()
                .map(|&(_, tier, gross, member, treasury)| (format!("salary:run_m:t{tier}"), gross, member, treasury, pct, 20))
                .collect();
            assert_eq!(paid(&conn), expected, "{pct}%, enforced {enforced}");
            let (member, treasury): (i64, i64) = (pcts.iter().map(|p| p.3).sum(), pcts.iter().map(|p| p.4).sum());
            assert_eq!(
                ledger::balances(&conn).unwrap(),
                json!({ "treasury": treasury + FIRST + FIRST_CLEAN, "members": { "codex": member } }),
                "{pct}%"
            );
            // Clients read it with the entry; the milestones' coins are not multiplied.
            let page = ledger::page(&conn, &ledger::LedgerQuery::default()).unwrap();
            for entry in page["entries"].as_array().unwrap() {
                let want = if entry["kind"] == "salary" { json!(pct) } else { Value::Null };
                assert_eq!(entry["salary"]["payMultiplierPct"], want, "{entry}");
            }
        }
    }
}

#[test]
fn without_a_position_or_at_one_hundred_percent_the_ledger_is_what_it_was() {
    let ledger_after = |prepare: &dyn Fn(&mut Connection)| {
        let mut conn = util::test_conn("world-multiplier-none");
        let session = session(&conn);
        prepare(&mut conn);
        save(&conn, "run_n", &three_tiers(&session, "codex"));
        // The session's id is random.
        dump(&conn).into_iter().map(|row| row.replace(&session, "S")).collect::<Vec<_>>()
    };
    let none = ledger_after(&|_| {});
    let salary = |n: i64, key: &str, title: &str, gross: i64, member: i64, treasury: i64, tier: i64| {
        format!(
            "id={n} entry_key='salary:run_n:{key}' kind='salary' agent_id='codex' gross={gross} member_delta={member} treasury_delta={treasury} \
             run_id='run_n' task_id='{key}' session_id='S' task_title='{title}' base_tier={tier} rework_count=0 final_tier={tier} \
             item_id=NULL request_json=NULL pay_multiplier_pct=100 treasury_pct=20 milestone_id=NULL"
        )
    };
    assert_eq!(
        none[..3],
        [salary(1, "t1", LOW.0, 100, 80, 20, 1), salary(2, "t2", MEDIUM.0, 200, 160, 40, 2), salary(3, "t3", HIGH.0, 300, 240, 60, 3)]
    );
    // A position at 100%, a member row without a position, and somebody else's multiplier.
    assert_eq!(ledger_after(&|conn| assign(conn, "codex", 100)), none);
    assert_eq!(
        ledger_after(&|conn| {
            assign(conn, "codex", 300);
            conn.execute("UPDATE org_members SET position_id = NULL", []).unwrap();
        }),
        none
    );
    assert_eq!(ledger_after(&|conn| assign(conn, "claude", 300)), none);
}

#[test]
fn a_later_change_of_position_leaves_every_entry_as_it_was() {
    let dir = util::test_dir("world-multiplier-later");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let session = session(&conn);
    let run = three_tiers(&session, "codex");
    assign(&mut conn, "codex", 137);
    save(&conn, "run_1", &run);
    let before = dump(&conn);
    let balances = ledger::balances(&conn).unwrap();
    let changes: [&dyn Fn(&mut Connection); 3] = [&|conn| assign(conn, "codex", 300), &|conn| assign(conn, "codex", 50), &|conn| {
        conn.execute("DELETE FROM org_positions", []).unwrap();
    }];
    for change in changes {
        change(&mut conn);
        // The run is saved again and the kernel starts again: neither pays nor rewrites anything.
        save(&conn, "run_1", &run);
        drop(conn);
        conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(back_pay_now(&mut conn), 0);
        assert_eq!(dump(&conn), before);
        assert_eq!(ledger::balances(&conn).unwrap(), balances);
        assert_eq!(ledger::reconcile(&conn).unwrap(), ledger::Reconciled::Consistent);
    }
    // The next salary uses what holds then: no position any more.
    save(&conn, "run_2", &with_session(one_task(LOW, &["passed"], "codex"), &session));
    assert_eq!(paid(&conn).pop().unwrap(), ("salary:run_2:core".into(), 100, 80, 20, 100, 20));
}

#[test]
fn back_pay_uses_the_position_held_when_it_writes_and_pays_once() {
    let dir = util::test_dir("world-multiplier-back");
    {
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        let session = session(&conn);
        assign(&mut conn, "codex", 300);
        store_merged_unpaid(&mut conn, "run_b", &three_tiers(&session, "codex"));
        assign(&mut conn, "codex", 51);
    } // killed between the merge and the salaries
    for (start, written) in [(1, 3), (2, 0)] {
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(back_pay_now(&mut conn), written, "start {start}");
        assert_eq!(paid(&conn).iter().map(|p| (p.1, p.4)).collect::<Vec<_>>(), [(51, 51), (102, 51), (153, 51)], "start {start}");
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 60, "members": { "codex": 246 } }), "start {start}");
    }
}

#[test]
fn a_position_that_cannot_be_read_holds_the_whole_run_until_a_later_start() {
    let mut conn = util::test_conn("world-multiplier-unreadable");
    let session = session(&conn);
    assign(&mut conn, "claude", 150);
    conn.execute_batch("ALTER TABLE org_positions RENAME TO org_positions_away;").unwrap();
    let run = merged(
        &session,
        vec![task("a", HIGH), task("b", LOW)],
        vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "claude", "passed")],
    );
    save(&conn, "run_u", &run);
    assert!(runs::get_run(&conn, "run_u").unwrap().is_some(), "the run is saved all the same");
    assert_eq!(count(&conn), 0, "nobody is paid at a guessed multiplier");
    conn.execute_batch("ALTER TABLE org_positions_away RENAME TO org_positions;").unwrap();
    assert_eq!(back_pay_now(&mut conn), 2);
    assert_eq!(paid(&conn).iter().map(|p| (p.1, p.4)).collect::<Vec<_>>(), [(300, 100), (150, 150)]);
}

#[test]
fn one_member_whose_position_cannot_be_read_holds_everybody_of_the_run() {
    let mut conn = util::test_conn("world-multiplier-one-unreadable");
    let session = session(&conn);
    assign(&mut conn, "claude", 150);
    // codex, who comes first, has no position and can be paid; only what claude holds is no number of percent.
    conn.execute_batch(
        "PRAGMA ignore_check_constraints = ON;
         UPDATE org_positions SET pay_multiplier_pct = 150.5 WHERE id = 'pos.staff';
         PRAGMA ignore_check_constraints = OFF;",
    )
    .unwrap();
    assert_eq!(pay_multiplier(&conn, "codex").unwrap(), 100);
    assert!(pay_multiplier(&conn, "claude").is_err());
    let run = merged(
        &session,
        vec![task("a", HIGH), task("b", LOW)],
        vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "claude", "passed")],
    );
    save(&conn, "run_o", &run);
    assert!(runs::get_run(&conn, "run_o").unwrap().is_some(), "the run is saved all the same");
    assert_eq!(count(&conn), 0, "nobody of the run is paid, not even the one before");
    assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 0, "members": {} }));
    assert_eq!(back_pay_now(&mut conn), 0, "still unreadable at the next start");
    assert_eq!(count(&conn), 0);
    conn.execute("UPDATE org_positions SET pay_multiplier_pct = 150 WHERE id = 'pos.staff'", []).unwrap();
    assert_eq!(back_pay_now(&mut conn), 2);
    assert_eq!(paid(&conn).iter().map(|p| (p.1, p.4)).collect::<Vec<_>>(), [(300, 100), (150, 150)]);
}

#[test]
fn a_corrupt_ledger_pays_nothing_whatever_the_multiplier() {
    let _flag = crate::world::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut conn = util::test_conn("world-multiplier-corrupt");
    let session = session(&conn);
    assign(&mut conn, "codex", 300);
    // An entry by hand that takes the treasury below zero (the trigger would refuse it).
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF; DROP TRIGGER world_ledger_post;
         INSERT INTO world_ledger (entry_key, kind, gross, member_delta, treasury_delta, item_id, request_json, created_at)
         VALUES ('purchase:hand', 'purchase', 5, 0, -5, 'furniture.books', '{}', 1);",
    )
    .unwrap();
    assert!(matches!(crate::world::startup(&mut conn).unwrap().balances, ledger::Reconciled::Corrupt { .. }));
    let run = three_tiers(&session, "codex");
    runs::save_run(&conn, "run_c", &run).unwrap();
    assert_eq!(crate::world::startup(&mut conn).unwrap().back_paid, 0);
    assert_eq!(count(&conn), 0);
    crate::world::open_money_for_test();
}

#[test]
fn four_connections_saving_the_same_runs_pay_each_task_once() {
    const RUNS: usize = 12;
    let _flag = crate::world::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    crate::world::open_money_for_test();
    let dir = util::test_dir("world-multiplier-race");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let session = session(&conn);
    assign(&mut conn, "codex", 51);
    let others: Vec<Connection> = (0..4).map(|_| crate::db::open_database(&dir).unwrap().conn).collect();
    let gate = std::sync::Barrier::new(others.len());
    std::thread::scope(|scope| {
        for (me, mut conn) in others.into_iter().enumerate() {
            let (gate, session) = (&gate, &session);
            scope.spawn(move || {
                gate.wait();
                for n in 0..RUNS {
                    // Each connection starts elsewhere and moves the position in between.
                    let run_id = format!("run_{}", (n + me * 3) % RUNS);
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
                    runs::save_run(&tx, &run_id, &three_tiers(session, "codex")).unwrap();
                    tx.execute(
                        "UPDATE org_positions SET pay_multiplier_pct = ? WHERE id = 'pos.staff'",
                        [[51, 137, 299, 300][(n + me) % 4]],
                    )
                    .unwrap();
                    tx.commit().unwrap();
                }
            });
        }
    });
    let salaries = paid(&conn);
    let table: BTreeMap<(i64, i64), (i64, i64, i64)> = TABLE.iter().map(|&(p, t, g, m, tr)| ((p, t), (g, m, tr))).collect();
    let mut keys = Vec::new();
    for (key, gross, member, treasury, pct, share) in &salaries {
        let tier = key[key.len() - 1..].parse().unwrap();
        assert_eq!(table[&(*pct, tier)], (*gross, *member, *treasury), "{key}: paid at the multiplier it records");
        assert_eq!(*share, 20);
        keys.push(key.clone());
    }
    keys.sort();
    let mut expected: Vec<String> = (0..RUNS).flat_map(|n| (1..=3).map(move |t| format!("salary:run_{n}:t{t}"))).collect();
    expected.sort();
    assert_eq!(keys, expected, "every task once, none lost");
    assert_eq!(back_pay_now(&mut conn), 0);
    assert_eq!(ledger::reconcile(&conn).unwrap(), ledger::Reconciled::Consistent);
    assert_eq!(ledger::balances(&conn).unwrap()["members"]["codex"], json!(salaries.iter().map(|s| s.2).sum::<i64>()));
}

/// Positions change coins; coins change nothing. Dispatch, planning and review name neither the
/// multiplier nor any table or word of the money, and of the organization the world reads only the
/// multiplier, in payroll. (`org/tests.rs` keeps the money out of `org/`, `persona.rs` the rest of
/// `world::` out of `orchestrator/`.)
#[test]
fn the_multiplier_is_read_by_payroll_alone_and_no_coin_reaches_dispatch_or_review() {
    fn sources(folder: &Path, into: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, into);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.to_string_lossy().ends_with("tests.rs") {
                into.push((path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let read = |folder: &str| {
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(folder), &mut files);
        files
    };
    let money = regex::Regex::new(r"(?i)pay_?multiplier|world_(ledger|balances|owned_items)|treasury|ledger::").unwrap();
    let orchestrator = read("orchestrator");
    assert!(orchestrator.len() > 20, "{}", orchestrator.len());
    for (name, text) in &orchestrator {
        assert!(!money.is_match(text), "{name}: {:?}", money.find(text));
    }
    let organization = regex::Regex::new(r"org_(members|positions|departments|settings)|org::").unwrap();
    let mut readers = Vec::new();
    for (name, text) in read("world") {
        let product = text.split("\n#[cfg(test)]\nmod tests").next().unwrap();
        readers.extend(product.lines().filter(|l| organization.is_match(l)).map(|l| (name.clone(), l.trim().to_string())));
    }
    assert_eq!(
        readers,
        [
            "let Some(row) = crate::org::known::stored_id(conn, agent_id)? else { return Ok(NO_MULTIPLIER) };",
            "\"SELECT p.pay_multiplier_pct FROM org_members m JOIN org_positions p ON p.id = m.position_id WHERE m.agent_id = ?\",",
        ]
        .map(|line| ("payroll.rs".to_string(), line.to_string()))
    );
}
