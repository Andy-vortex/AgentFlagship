// Tests for schema version 12 and the storage of scheduled tasks (block O4c).

use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use super::model::{CONTENT_MAX_CHARS, ENABLED_TOTAL, GRACE_MAX_MINUTES, Missed, NAME_MAX_CHARS, PER_SESSION, RUNS_KEPT, Reason, Trigger};
use super::spec::Spec;
use super::store::{self, CostAck, Outcome, Schedule};
use crate::{db, util};

fn steps_through(version: i64) -> &'static [db::Migration] {
    &db::MIGRATIONS[..db::MIGRATIONS.iter().filter(|m| m.version <= version).count()]
}

fn at_version(version: i64) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    db::run_migrations(&conn, steps_through(version)).unwrap();
    conn
}

fn objects(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY type, name").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

/// Every table with all its rows, every column as an SQL literal; the record of step 12 left out.
fn everything(conn: &Connection) -> Vec<(String, Vec<String>)> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'schedule%' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let rows = |table: &str| -> Vec<String> {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = stmt.column_count();
        let mut rows: Vec<String> = stmt
            .query_map([], |r| {
                Ok((0..columns).map(|i| format!("{:?}", r.get_ref(i).map(rusqlite::types::Value::try_from))).collect::<Vec<_>>().join(","))
            })
            .unwrap()
            .map(Result::unwrap)
            .filter(|row| table != "schema_migrations" || !row.contains("Integer(12)"))
            .collect();
        rows.sort();
        rows
    };
    tables.into_iter().map(|table| (table.clone(), rows(&table))).collect()
}

/// A database that has been in use since release 1.2.0: the version 4 sample of
/// packages/desktop/test, filled, upgraded to version 11 and filled again.
fn old_library(conn: &Connection) {
    conn.execute_batch(include_str!("../../../../packages/desktop/test/history-v1.2.0.sql")).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, require_plan_approval, created_at, updated_at)
           VALUES ('old', '旧会话', '/w', 'claude', 1, 1, 1), ('free', '不用确认', '/w', 'codex', 0, 2, 2);
         INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES
           ('m1', 'old', 'user', 'USER_TEXT', '青铜色的风铃', 2), ('m2', 'old', 'claude', 'PLAN_APPROVAL_CARD', '方案', 3);
         INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, created_at, updated_at) VALUES ('t1', 'old', 'codex', 'Codex', '任务', 1, 1);
         INSERT INTO attachments (id, session_id, filename, original_name, mime_type, size, kind, local_path, url, created_at)
           VALUES ('a1', 'old', 'a.png', 'a.png', 'image/png', 1, 'image', '/a.png', '/u', 1);
         INSERT INTO project_memories (id, workspace_path, rule_summary, updated_at) VALUES ('mem1', '/w', '旧记忆', 1);
         INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p1', 'P', 'openai', 'http://x', '', 1);
         INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('c1', 'c', 'C', 'p1', 'm', 1);
         INSERT INTO app_settings (key, value_json, updated_at) VALUES ('k', '{}', 1);",
    )
    .unwrap();
    db::run_migrations(conn, steps_through(11)).unwrap();
    conn.execute_batch(
        "INSERT INTO world_ledger (entry_key, kind, gross, member_delta, treasury_delta, milestone_id, created_at) VALUES ('bonus:first', 'bonus', 10, 0, 10, 'first', 5);
         INSERT INTO local_size_consents (project_id, root_path, files, bytes, text_hash, agreed_at) VALUES ('p', '/r', 1, 1, 'h', 1);",
    )
    .unwrap();
}

// O4c: step 12 adds these objects, two columns to `messages`, and leaves everything else as it was.
#[test]
fn version_12_adds_exactly_two_tables_and_their_indexes() {
    let before = objects(&at_version(11));
    let after = objects(&at_version(12));
    let messages = |all: &[(String, String, String)]| all.iter().find(|o| o.1 == "messages").unwrap().2.clone();
    let columns = ", source_json TEXT, planning_open INTEGER NOT NULL DEFAULT 0";
    assert!(messages(&after).contains(columns));
    assert_eq!(messages(&after).replacen(columns, "", 1), messages(&before), "two columns, nothing else");
    assert!(before.iter().all(|o| o.1 == "messages" || after.contains(o)), "an older object changed or vanished");
    let added: Vec<(&str, &str)> =
        after.iter().filter(|o| o.1 != "messages" && !before.contains(o)).map(|(t, n, _)| (t.as_str(), n.as_str())).collect();
    assert_eq!(
        added,
        [
            ("index", "messages_planning_open"),
            ("index", "schedule_runs_posted_slot"),
            ("index", "schedules_session"),
            ("index", "sqlite_autoindex_schedule_runs_1"),
            ("index", "sqlite_autoindex_schedule_runs_2"),
            ("index", "sqlite_autoindex_schedules_1"),
            ("table", "schedule_runs"),
            ("table", "schedules"),
        ]
    );
}

// O4c: in a library used since 1.2.0, step 12 changes no value of any row and adds no task.
#[test]
fn an_old_library_keeps_every_row_of_every_other_table() {
    let conn = Connection::open_in_memory().unwrap();
    old_library(&conn);
    let before = everything(&conn);
    for table in [
        "sessions",
        "messages",
        "messages_fts",
        "thread_nodes",
        "attachments",
        "project_memories",
        "providers",
        "custom_agents",
        "app_settings",
        "world_ledger",
        "world_balances",
        "world_profile",
        "local_size_consents",
        "schema_migrations",
    ] {
        assert!(before.iter().any(|(name, rows)| name == table && !rows.is_empty()), "the sample has rows in {table}");
    }
    assert!(before.iter().any(|(name, rows)| name.starts_with("org_") && !rows.is_empty()), "the sample has an organization");
    assert_eq!(db::run_migrations(&conn, steps_through(12)).unwrap(), [12]);
    let after = everything(&conn);
    assert_eq!(after.len(), before.len());
    for (was, is) in before.iter().zip(&after) {
        if was.0 == "messages" {
            // Everything said so far is the user's own and nothing is planning.
            let kept: Vec<String> = was.1.iter().map(|row| format!("{row},Ok(Ok(Null)),Ok(Ok(Integer(0)))")).collect();
            assert_eq!(kept, is.1, "rows of messages");
            continue;
        }
        assert_eq!(was, is, "rows of {}", was.0);
    }
    for table in ["schedules", "schedule_runs"] {
        let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "{table} starts empty");
    }
}

// O4c: a step that fails half way leaves version 11 as it was, and the real one still applies.
#[test]
fn a_failing_step_leaves_version_11() {
    fn broken(conn: &Connection) -> rusqlite::Result<()> {
        store::up(conn)?;
        conn.execute_batch("THIS IS NOT SQL;")
    }
    let conn = at_version(11);
    let before = objects(&conn);
    let error = db::run_migrations(&conn, &[db::Migration { version: 12, name: "scheduled_tasks", up: broken }]).unwrap_err();
    assert!(matches!(error, db::MigrationError::Sql { version: 12, .. }), "{error}");
    assert_eq!(db::user_version(&conn).unwrap(), 11);
    assert_eq!(objects(&conn), before);
    assert_eq!(db::run_migrations(&conn, steps_through(12)).unwrap(), [12]);
}

// O4c: opening a version 11 file backs it up once and upgrades it; running the step again keeps the tasks.
#[test]
fn a_version_11_file_is_backed_up_and_the_step_is_reentrant() {
    let dir = util::test_dir("schedules-v11");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        db::run_migrations(&conn, steps_through(11)).unwrap();
        conn.execute_batch(SESSION).unwrap();
    }
    let opened = db::open_database(&dir).unwrap();
    assert_eq!(opened.previous_version, Some(11));
    assert_eq!(opened.applied, (12..=db::LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let backup = db::backup_path(&path, 11);
    assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
    store::insert(&opened.conn, &task("sch_1")).unwrap();
    store::up(&opened.conn).unwrap();
    assert_eq!(store::get(&opened.conn, "sch_1").unwrap(), Some(task("sch_1")));
    drop(opened);
    let copy = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(db::user_version(&copy).unwrap(), 11);
    assert!(!objects(&copy).iter().any(|(_, name, _)| name.starts_with("schedule")), "the backup is the version 11 file");
}

const SESSION: &str = "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', 't', '/w', 'claude', 1, 1);";

fn library() -> Connection {
    let conn = at_version(12);
    conn.execute_batch(SESSION).unwrap();
    conn
}

fn task(id: &str) -> Schedule {
    Schedule {
        id: id.into(),
        session_id: "s1".into(),
        name: "早会".into(),
        content: "汇报一下进度".into(),
        spec: Spec::parse(r#"{"kind":"daily","time":"09:00"}"#).unwrap(),
        enabled: true,
        missed: Missed::LatestWithinGrace,
        grace_minutes: 30,
        next_run_at: 1000,
        last_run_at: None,
        cost_ack: Some(CostAck { at: 5, agent: "claude".into() }),
        created_at: 5,
        updated_at: 6,
        supervisor: "claude".into(),
    }
}

// O4c: the table itself refuses a task that is not the user's, an unknown policy, and a half-written agreement.
#[test]
fn the_tables_refuse_bad_rows() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    for change in [
        "created_by = 'codex'",
        "created_by = 'supervisor'",
        "missed_policy = 'all'",
        "grace_minutes = 721",
        "grace_minutes = -1",
        "enabled = 2",
        "spec_json = '[]'",
        "name = ''",
        "content = ''",
        "cost_ack_at = NULL",
        "cost_ack_agent = NULL",
        "session_id = 'nobody'",
    ] {
        assert!(conn.execute(&format!("UPDATE schedules SET {change}"), []).is_err(), "{change}");
    }
    store::record(&conn, "sch_1", Trigger::Scheduled, 7, &Outcome::Posted { message_id: "m".into() }, 8).unwrap();
    for change in
        ["status = 'approved'", "trigger = 'event'", "message_id = NULL", "reason_code = 'missed'", "occurrences = 0", "schedule_id = 'x'"]
    {
        assert!(conn.execute(&format!("UPDATE schedule_runs SET {change}"), []).is_err(), "{change}");
    }
    let skipped = conn.execute(
        "INSERT INTO schedule_runs (id, schedule_id, run_number, trigger, scheduled_for, status, created_at) VALUES ('r', 'sch_1', 9, 'manual', 1, 'skipped_busy', 1)",
        [],
    );
    assert!(skipped.is_err(), "a skipped run says why");
}

// O4h: earlier kernels stored the supervisor alone, for words that were not true. That agreement no longer holds:
// the task stays as it is, runs nothing, and asks again.
#[test]
fn an_agreement_to_the_earlier_words_does_not_hold() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    assert!(store::get(&conn, "sch_1").unwrap().unwrap().cost_confirmed());
    for stored in ["claude", "1:claude", ""] {
        conn.execute("UPDATE schedules SET cost_ack_agent = ?", [stored]).unwrap();
        let found = store::get(&conn, "sch_1").unwrap().unwrap();
        assert!(!found.cost_confirmed() && found.enabled, "{stored}");
        assert!(found.view()["costAckAt"].is_null(), "{stored}");
    }
    store::save(&conn, &task("sch_1")).unwrap();
    assert!(store::get(&conn, "sch_1").unwrap().unwrap().cost_confirmed());
}

// O4c: what is stored is read back; the answer hides an agreement given for another supervisor.
#[test]
fn a_task_is_stored_and_read_back() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    let mut found = store::get(&conn, "sch_1").unwrap().unwrap();
    assert_eq!(found, task("sch_1"));
    let view = found.view();
    assert_eq!((view["costAckAt"].as_i64(), view["nextRunAt"].as_i64(), view["createdBy"].as_str()), (Some(5), Some(1000), Some("user")));
    assert_eq!(view["spec"], serde_json::json!({"kind": "daily", "time": "09:00"}));

    found.name = "晚会".into();
    found.enabled = false;
    found.missed = Missed::Skip;
    store::save(&conn, &found).unwrap();
    conn.execute("UPDATE sessions SET supervisor_agent_id = 'codex'", []).unwrap();
    let again = store::get(&conn, "sch_1").unwrap().unwrap();
    assert_eq!(again, Schedule { supervisor: "codex".into(), ..found });
    assert!(!again.cost_confirmed());
    assert_eq!((again.view()["costAckAt"].clone(), again.view()["nextRunAt"].clone()), (Value::Null, Value::Null));
    assert!(store::enabled_ids(&conn).unwrap().is_empty());
    assert_eq!(store::count_in_session(&conn, "s1").unwrap(), 1);
}

// O4c: a slot is posted at most once, by the table's own rule; clicks are not slots.
#[test]
fn a_slot_is_posted_once() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    let posted = |trigger, slot, id: &str| store::record(&conn, "sch_1", trigger, slot, &Outcome::Posted { message_id: id.into() }, 9);
    assert!(!store::slot_posted(&conn, "sch_1", 100).unwrap());
    posted(Trigger::Scheduled, 100, "m1").unwrap();
    assert!(store::slot_posted(&conn, "sch_1", 100).unwrap());
    assert!(posted(Trigger::Scheduled, 100, "m2").is_err());
    posted(Trigger::Manual, 100, "m3").unwrap();
    posted(Trigger::Scheduled, 200, "m4").unwrap();
    assert_eq!(store::get(&conn, "sch_1").unwrap().unwrap().last_run_at, Some(200));
}

// O4c: skips for one reason in a row are one row; anything else starts a new one.
#[test]
fn repeated_skips_fold_into_one_row() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    let skip = |trigger, slot, reason| store::record(&conn, "sch_1", trigger, slot, &Outcome::not(reason, slot), slot + 1).unwrap();
    let first = skip(Trigger::Scheduled, 100, Reason::BusyPendingPlan);
    assert_eq!((first["occurrences"].as_i64(), first["lastOccurrenceAt"].clone()), (Some(1), Value::Null));
    let second = skip(Trigger::Scheduled, 200, Reason::BusyPendingPlan);
    assert_eq!(second["id"], first["id"]);
    assert_eq!(
        (second["scheduledFor"].as_i64(), second["occurrences"].as_i64(), second["lastOccurrenceAt"].as_i64()),
        (Some(100), Some(2), Some(200))
    );
    let other_reason = skip(Trigger::Scheduled, 300, Reason::BusyExecuting);
    let manual = skip(Trigger::Manual, 400, Reason::BusyExecuting);
    let missed =
        store::record(&conn, "sch_1", Trigger::Scheduled, 500, &Outcome::Not { reason: Reason::Missed, times: 3, last: 700 }, 701).unwrap();
    assert_eq!(
        (missed["reason"].as_str(), missed["lastOccurrenceAt"].as_i64()),
        (Some("应用没有打开，或电脑在睡眠，错过 3 次。"), Some(700))
    );
    let more =
        store::record(&conn, "sch_1", Trigger::Scheduled, 800, &Outcome::Not { reason: Reason::Missed, times: 2, last: 900 }, 901).unwrap();
    assert_eq!(
        (more["id"].clone(), more["occurrences"].as_i64(), more["lastOccurrenceAt"].as_i64()),
        (missed["id"].clone(), Some(5), Some(900))
    );
    assert!(more["reason"].as_str().unwrap().contains("错过 5 次"));
    let failed = skip(Trigger::Scheduled, 1000, Reason::PostFailed);
    let failed_again = skip(Trigger::Scheduled, 1100, Reason::PostFailed);
    let numbers: Vec<i64> =
        [first, other_reason, manual, missed, failed, failed_again].iter().map(|r| r["runNumber"].as_i64().unwrap()).collect();
    assert_eq!(numbers, [1, 2, 3, 4, 5, 6], "a failure is never folded");
    assert_eq!(store::get(&conn, "sch_1").unwrap().unwrap().last_run_at, Some(1100));
}

// O4c: the newest 100 rows stay, numbers go on, pages walk the rest; deleting the task or its session deletes them.
#[test]
fn the_history_is_bounded_and_goes_with_the_task() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    store::insert(&conn, &task("sch_2")).unwrap();
    store::record(&conn, "sch_2", Trigger::Scheduled, 1, &Outcome::Posted { message_id: "other".into() }, 1).unwrap();
    for i in 1..=130 {
        store::record(&conn, "sch_1", Trigger::Scheduled, i, &Outcome::Posted { message_id: format!("m{i}") }, i).unwrap();
    }
    let numbers = |page: &[Value]| page.iter().map(|r| r["runNumber"].as_i64().unwrap()).collect::<Vec<_>>();
    let (all, more) = store::runs(&conn, "sch_1", None, 200).unwrap();
    assert_eq!((numbers(&all), more), ((31..=130).rev().collect::<Vec<_>>(), false));
    let (page, more) = store::runs(&conn, "sch_1", Some(51), 20).unwrap();
    assert_eq!((numbers(&page), more), ((31..=50).rev().collect::<Vec<_>>(), false));
    let (page, more) = store::runs(&conn, "sch_1", None, 20).unwrap();
    assert_eq!((numbers(&page), more), ((111..=130).rev().collect::<Vec<_>>(), true));
    assert_eq!(store::runs(&conn, "sch_2", None, 20).unwrap().0.len(), 1, "another task keeps its own");

    let left = |id: &str| conn.query_row("SELECT count(*) FROM schedule_runs WHERE schedule_id = ?", [id], |r| r.get::<_, i64>(0)).unwrap();
    assert!(store::delete(&conn, "sch_1").unwrap());
    assert!(!store::delete(&conn, "sch_1").unwrap());
    assert_eq!((left("sch_1"), left("sch_2")), (0, 1));
    conn.execute("DELETE FROM sessions WHERE id = 's1'", []).unwrap();
    assert_eq!(left("sch_2"), 0);
    assert_eq!(store::get(&conn, "sch_2").unwrap(), None);
}

// O4c: a posted run whose planning never began says so after a restart, once, and stays posted.
#[test]
fn a_run_stopped_before_planning_is_marked() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    let record = |slot: i64| {
        store::record(&conn, "sch_1", Trigger::Scheduled, slot, &Outcome::Posted { message_id: format!("m{slot}") }, slot).unwrap()
    };
    let id = |run: &Value| run["id"].as_str().unwrap().to_string();
    let (begun, cut) = (record(1), record(2));
    assert_eq!(store::mark_started(&conn, &id(&begun), 3).unwrap()["startedAt"].as_i64(), Some(3));
    assert_eq!(store::mark_stopped_before_start(&conn).unwrap(), 1);
    assert_eq!(store::mark_stopped_before_start(&conn).unwrap(), 0);
    let cut = store::run(&conn, &id(&cut)).unwrap();
    assert_eq!((cut["status"].as_str(), cut["reasonCode"].as_str()), (Some("posted"), Some("stopped_before_start")));
    assert_eq!(store::run(&conn, &id(&begun)).unwrap()["reasonCode"], Value::Null);
}

// O4c: a stored text that is none of ours is an error, not a default.
#[test]
fn a_damaged_row_is_an_error() {
    let conn = library();
    store::insert(&conn, &task("sch_1")).unwrap();
    conn.execute("UPDATE schedules SET spec_json = ?", params![r#"{"kind":"cron"}"#]).unwrap();
    assert!(store::get(&conn, "sch_1").is_err());
}

// O4c: the codes and limits are the ones of packages/shared/src/schedule.ts, in the same order.
#[test]
fn codes_and_limits_equal_the_shared_ones() {
    let source = include_str!("../../../../packages/shared/src/schedule.ts");
    let block = |name: &str| {
        let start = source.find(&format!("export const {name} = ")).unwrap_or_else(|| panic!("{name}"));
        &source[start..start + source[start..].find("as const").unwrap()]
    };
    let quoted = |text: &str| -> Vec<String> {
        text.lines()
            .flat_map(|l| l.split("//").next().unwrap_or("").split('\'').skip(1).step_by(2).map(str::to_string).collect::<Vec<_>>())
            .collect()
    };
    assert_eq!(quoted(block("SCHEDULE_REASON_CODES")), Reason::ALL.map(Reason::code));
    assert_eq!(quoted(block("SCHEDULE_MISSED_POLICIES")), [Missed::Skip, Missed::LatestWithinGrace].map(Missed::code));
    assert_eq!(quoted(block("SCHEDULE_RUN_TRIGGERS")), [Trigger::Scheduled, Trigger::Manual].map(Trigger::code));
    let statuses = quoted(block("SCHEDULE_RUN_STATUSES"));
    for reason in Reason::ALL {
        assert!(statuses.iter().any(|s| s == reason.status()), "{reason:?}");
    }
    let limits = block("SCHEDULE_LIMITS");
    for (name, value) in [
        ("nameMaxChars", NAME_MAX_CHARS as i64),
        ("contentMaxChars", CONTENT_MAX_CHARS as i64),
        ("perSession", PER_SESSION),
        ("enabledTotal", ENABLED_TOTAL),
        ("runsKept", RUNS_KEPT),
        ("graceMaxMinutes", GRACE_MAX_MINUTES),
    ] {
        assert!(limits.contains(&format!("{name}: {value},")), "{name}");
    }
    // The page says of a run that it made up for a missed slot from the same moment on as the kernel.
    let late = source.split("SCHEDULE_LATE_TOLERANCE_MS = ").nth(1).unwrap().split(';').next().unwrap();
    assert_eq!(late.replace('_', "").parse::<i64>().unwrap(), super::due::LATE_TOLERANCE_MS);
}
