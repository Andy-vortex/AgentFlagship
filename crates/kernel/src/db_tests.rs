use super::*;

fn schema(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt =
        conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

fn migrated_to(version: i64) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    configure(&conn).unwrap();
    let steps: Vec<&Migration> = MIGRATIONS.iter().filter(|m| m.version <= version).collect();
    for step in steps {
        run_migrations(&conn, std::slice::from_ref(step)).unwrap();
    }
    conn
}

#[test]
fn bundled_sqlite_has_fts5_with_trigram() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='trigram'); INSERT INTO t VALUES ('你好契约');").unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM t WHERE t MATCH '好契约'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

/// Every object version 7 adds, as (type, name). `sqlite_sequence` is SQLite's own table for
/// the first AUTOINCREMENT table; the autoindexes back the PRIMARY KEY and UNIQUE constraints.
const V7_OBJECTS: &[(&str, &str)] = &[
    ("index", "sqlite_autoindex_member_equipment_1"),
    ("index", "sqlite_autoindex_member_equipment_2"),
    ("index", "sqlite_autoindex_member_profiles_1"),
    ("index", "sqlite_autoindex_world_balances_1"),
    ("index", "sqlite_autoindex_world_ledger_1"),
    ("index", "sqlite_autoindex_world_owned_items_1"),
    ("index", "sqlite_autoindex_world_owned_items_2"),
    ("index", "world_ledger_agent"),
    ("index", "world_ledger_run"),
    ("index", "world_owned_owner"),
    ("table", "member_equipment"),
    ("table", "member_profiles"),
    ("table", "sqlite_sequence"),
    ("table", "world_balances"),
    ("table", "world_ledger"),
    ("table", "world_owned_items"),
    ("table", "world_profile"),
    ("trigger", "world_ledger_no_delete"),
    ("trigger", "world_ledger_no_overwrite"),
    ("trigger", "world_ledger_no_update"),
    ("trigger", "world_ledger_post"),
];

/// Every object of sqlite_master, internal ones included, as (type, name, sql).
fn full_schema(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY type, name").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

#[test]
fn version_7_adds_exactly_the_world_objects_and_leaves_version_6_untouched() {
    let before = full_schema(&migrated_to(6));
    let after = full_schema(&migrated_to(7));
    for object in &before {
        assert!(after.contains(object), "a version 6 object changed or vanished: {object:?}");
    }
    let added: Vec<(&str, &str)> = after.iter().filter(|o| !before.contains(o)).map(|(t, n, _)| (t.as_str(), n.as_str())).collect();
    assert_eq!(added, V7_OBJECTS);
}

#[test]
fn fresh_database_reaches_the_latest_version_with_every_step_recorded() {
    let conn = migrated_to(0);
    let applied = run_migrations(&conn, MIGRATIONS).unwrap();
    assert_eq!(applied, (1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    assert_eq!(user_version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
    let rows: Vec<(i64, String)> = conn
        .prepare("SELECT version, name FROM schema_migrations ORDER BY version")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected: Vec<(i64, String)> = MIGRATIONS.iter().map(|m| (m.version, m.name.to_string())).collect();
    assert_eq!(rows, expected);
    for table in [
        "sessions",
        "messages_fts",
        "repo_symbols_fts",
        "external_source_consents",
        "workspace_command_approvals",
        "world_profile",
        "member_profiles",
        "world_ledger",
        "world_balances",
        "world_owned_items",
        "member_equipment",
        "local_projects",
    ] {
        assert!(schema(&conn).iter().any(|(_, name, _)| name == table), "{table}");
    }
    let (rows, name, started, updated): (i64, String, i64, i64) = conn
        .query_row("SELECT count(*), display_name, economy_started_at, updated_at FROM world_profile", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!((rows, name.as_str()), (1, "我的办公室"));
    assert!(started > 0 && started == updated);
    let columns: Vec<String> =
        conn.prepare("PRAGMA table_info(sessions)").unwrap().query_map([], |r| r.get(1)).unwrap().map(Result::unwrap).collect();
    assert!(columns.contains(&"rolling_summary".to_string()) && columns.contains(&"summarized_count".to_string()));
}

#[test]
fn every_intermediate_version_migrates_to_the_same_schema_and_keeps_data() {
    let fresh = migrated_to(LATEST_SCHEMA_VERSION);
    let reference = schema(&fresh);
    for start in 1..LATEST_SCHEMA_VERSION {
        let conn = migrated_to(start);
        assert_eq!(user_version(&conn).unwrap(), start);
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', 't', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('m1', 's1', 'user', 'USER_TEXT', '迁移前的消息', 2)",
            [],
        )
        .unwrap();
        let applied = run_migrations(&conn, MIGRATIONS).unwrap();
        assert_eq!(applied, ((start + 1)..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>(), "from {start}");
        assert_eq!(user_version(&conn).unwrap(), LATEST_SCHEMA_VERSION);
        assert_eq!(schema(&conn), reference, "schema after migrating from {start}");
        let hits: i64 = conn.query_row("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH '迁移前'", [], |r| r.get(0)).unwrap();
        assert_eq!(hits, 1);
    }
}

#[test]
fn a_failing_step_rolls_back_and_stops() {
    fn broken(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute_batch("CREATE TABLE half_done (x); THIS IS NOT SQL;")
    }
    let conn = migrated_to(5);
    let steps = [Migration { version: 6, name: "broken", up: broken }];
    let error = run_migrations(&conn, &steps).unwrap_err();
    assert!(matches!(error, MigrationError::Sql { version: 6, .. }));
    assert_eq!(user_version(&conn).unwrap(), 5);
    assert!(!schema(&conn).iter().any(|(_, name, _)| name == "half_done"));
    let recorded: i64 = conn.query_row("SELECT count(*) FROM schema_migrations WHERE version = 6", [], |r| r.get(0)).unwrap();
    assert_eq!(recorded, 0);
}

#[test]
fn newer_database_is_refused_without_changes() {
    let dir = util::test_dir("newer");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&format!("CREATE TABLE future (x); PRAGMA user_version = {};", LATEST_SCHEMA_VERSION + 1)).unwrap();
    }
    let before = fs::read(&path).unwrap();
    let error = open_database(&dir).err().expect("must refuse");
    assert!(matches!(error, OpenError::Newer { found } if found == LATEST_SCHEMA_VERSION + 1));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!backup_path(&path, LATEST_SCHEMA_VERSION + 1).exists());
    fs::remove_dir_all(&dir).unwrap();
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// Ruling 11: the version is read from the header, so a WAL database above the latest version is refused
/// without a `-wal` or `-shm` file (a read-only SQLite connection leaves both behind).
#[test]
fn a_newer_wal_database_is_refused_without_any_new_file() {
    let dir = util::test_dir("newer-wal");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        run_migrations(&conn, MIGRATIONS).unwrap();
        conn.execute_batch(&format!("PRAGMA user_version = {};", LATEST_SCHEMA_VERSION + 1)).unwrap();
    }
    let names = names_in(&dir);
    assert_eq!(names, ["history.db"], "the closing connection removed its -wal and -shm");
    let before = fs::read(&path).unwrap();
    let error = open_database(&dir).err().expect("must refuse");
    assert!(matches!(error, OpenError::Newer { found } if found == LATEST_SCHEMA_VERSION + 1), "{error}");
    assert_eq!(names_in(&dir), names);
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_header_gives_the_same_version_as_sqlite() {
    let dir = util::test_dir("header");
    let path = dir.join("history.db");
    for version in [0, 1, 7, 8, 65_536, i64::from(i32::MAX), -1] {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&format!("CREATE TABLE IF NOT EXISTS t (x); PRAGMA user_version = {version};")).unwrap();
        drop(conn);
        assert_eq!(header_version(&path).unwrap(), Some(version));
        assert_eq!(existing_version(&path).unwrap(), Some(version));
    }
    let other = dir.join("not-a-db");
    fs::write(&other, vec![b'x'; 200]).unwrap();
    assert_eq!(header_version(&other).unwrap(), None);
    assert!(matches!(existing_version(&other), Err(OpenError::Sql(_))), "SQLite reports a file that is not a database");
    fs::write(&other, b"SQLite format 3\0short").unwrap();
    assert_eq!(header_version(&other).unwrap(), None);
    fs::remove_dir_all(&dir).unwrap();
}

/// A version 4 database in `dir`, as an earlier kernel left it.
fn version_4_database(name: &str) -> (util::TestDir, PathBuf) {
    let dir = util::test_dir(name);
    let path = dir.join("history.db");
    let conn = Connection::open(&path).unwrap();
    configure(&conn).unwrap();
    run_migrations(&conn, &MIGRATIONS[..4]).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
        [],
    )
    .unwrap();
    (dir, path)
}

fn assert_backup_of_4(backup: &Path) {
    let copy = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(user_version(&copy).unwrap(), 4);
    let title: String = copy.query_row("SELECT title FROM sessions", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "旧");
}

fn no_links(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[test]
fn without_hard_links_the_backup_is_published_by_rename() {
    let (dir, path) = version_4_database("backup-nolink");
    let publish = Publish { link: no_links, ..REAL_PUBLISH };
    let target = backup_path(&path, 4);
    assert_eq!(take_backup_with(&path, 4, &publish).unwrap().as_deref(), Some(target.as_path()));
    assert_backup_of_4(&target);
    assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"]);
    // The next start finds it and takes no second copy.
    assert!(take_backup_with(&path, 4, &publish).unwrap().is_none());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_backup_another_process_published_first_counts_as_done() {
    // The other process publishes its copy just before this one, with a link …
    fn link_lost_race(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::copy(from, to)?;
        fs::hard_link(from, to)
    }
    // … or, on a volume without links, just before the rename.
    fn no_links_lost_race(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::copy(from, to)?;
        no_links(from, to)
    }
    fn never_rename(_: &Path, _: &Path) -> std::io::Result<()> {
        panic!("an existing backup must not be replaced")
    }
    for (name, link) in
        [("backup-race-link", link_lost_race as fn(&Path, &Path) -> std::io::Result<()>), ("backup-race-rename", no_links_lost_race)]
    {
        let (dir, path) = version_4_database(name);
        let publish = Publish { link, rename: never_rename, ..REAL_PUBLISH };
        assert!(take_backup_with(&path, 4, &publish).unwrap().is_none(), "{name}");
        assert_backup_of_4(&backup_path(&path, 4));
        assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"], "{name}");
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn two_kernels_backing_up_at_once_both_start() {
    let (dir, path) = version_4_database("backup-both");
    let barrier = std::sync::Barrier::new(2);
    let results: Vec<Result<Option<PathBuf>, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    take_backup(&path, 4).map_err(|e| e.to_string())
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert!(results.iter().any(|r| r.as_ref().unwrap().is_some()), "one of them took the backup: {results:?}");
    assert_backup_of_4(&backup_path(&path, 4));
    assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal", "history.db.schema-v4.bak"]);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_backup_stops_the_start_and_leaves_no_partial_file() {
    fn disk_full(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("磁盘已满"))
    }
    fn sync_fails(_: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("磁盘已满"))
    }
    // A rename that fails after it wrote part of the file under the final name is not
    // possible (a rename is one step), so the failure points are the flush and the rename.
    for (name, publish) in [
        ("backup-rename-fails", Publish { link: no_links, rename: disk_full, ..REAL_PUBLISH }),
        ("backup-sync-fails", Publish { sync: sync_fails, ..REAL_PUBLISH }),
        ("backup-link-fails", Publish { link: disk_full, rename: disk_full, ..REAL_PUBLISH }),
    ] {
        let (dir, path) = version_4_database(name);
        let error = take_backup_with(&path, 4, &publish).expect_err(name);
        assert!(matches!(&error, OpenError::Backup(text) if text.contains("磁盘已满")), "{name}: {error}");
        assert!(error.to_string().starts_with("升级前备份失败"), "{error}");
        assert_eq!(names_in(&dir), ["history.db", "history.db-shm", "history.db-wal"], "{name}");
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn a_file_under_the_backup_name_that_is_no_backup_stops_the_start() {
    let (dir, path) = version_4_database("backup-bogus");
    let target = backup_path(&path, 4);
    for content in [&b""[..], b"half a file", b"SQLite format 3\0"] {
        fs::write(&target, content).unwrap();
        let error = take_backup(&path, 4).expect_err("must refuse");
        assert!(error.to_string().contains("不是有效的备份文件"), "{error}");
        assert_eq!(fs::read(&target).unwrap(), content, "left as it is");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn older_database_is_backed_up_once_before_migrating() {
    let dir = util::test_dir("backup");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        run_migrations(&conn, &MIGRATIONS[..4]).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
    }
    let opened = open_database(&dir).unwrap();
    assert_eq!(opened.previous_version, Some(4));
    assert_eq!(opened.applied, (5..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let backup = backup_path(&path, 4);
    assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
    drop(opened);
    let copy = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(user_version(&copy).unwrap(), 4);
    let title: String = copy.query_row("SELECT title FROM sessions", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "旧");
    drop(copy);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let again = open_database(&dir).unwrap();
    assert_eq!(again.previous_version, Some(LATEST_SCHEMA_VERSION));
    assert!(again.backup.is_none() && again.applied.is_empty());
    let names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names.iter().filter(|n| n.ends_with(".bak")).count(), 1, "{names:?}");
    drop(again);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_version_6_database_is_backed_up_and_upgraded_keeping_its_data() {
    let dir = util::test_dir("backup6");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        run_migrations(&conn, &MIGRATIONS[..6]).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s6', '六', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
    }
    let opened = open_database(&dir).unwrap();
    assert_eq!(opened.previous_version, Some(6));
    assert_eq!(opened.applied, (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let backup = backup_path(&path, 6);
    assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
    let title: String = opened.conn.query_row("SELECT title FROM sessions WHERE id = 's6'", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "六");
    drop(opened);
    let copy = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(user_version(&copy).unwrap(), 6);
    assert!(!schema(&copy).iter().any(|(_, name, _)| name.starts_with("world_")), "the backup is the version 6 file");
    drop(copy);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn v7_is_reentrant() {
    let conn = migrated_to(7);
    let (started, updated): (i64, i64) =
        conn.query_row("SELECT economy_started_at, updated_at FROM world_profile", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let before = full_schema(&conn);
    std::thread::sleep(std::time::Duration::from_millis(5));
    v7(&conn).unwrap();
    assert_eq!(full_schema(&conn), before);
    let rows: Vec<(i64, i64)> = conn
        .prepare("SELECT economy_started_at, updated_at FROM world_profile")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows, [(started, updated)], "one row, and the economy start is kept");
}

#[test]
fn v7_failure_leaves_version_6() {
    fn world_then_broken(conn: &Connection) -> rusqlite::Result<()> {
        v7(conn)?;
        conn.execute_batch("THIS IS NOT SQL;")
    }
    let conn = migrated_to(6);
    let before = full_schema(&conn);
    let steps = [Migration { version: 7, name: "world_profiles_and_ledger", up: world_then_broken }];
    let error = run_migrations(&conn, &steps).unwrap_err();
    assert!(matches!(error, MigrationError::Sql { version: 7, .. }));
    assert_eq!(user_version(&conn).unwrap(), 6);
    assert_eq!(full_schema(&conn), before, "no world table, index or trigger is left");
    let recorded: i64 = conn.query_row("SELECT count(*) FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
    assert_eq!(recorded, 0);
    assert_eq!(
        run_migrations(&conn, MIGRATIONS).unwrap(),
        (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>(),
        "the real step still applies afterwards"
    );
}

static ONCE_ONLY_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[test]
fn concurrent_upgrade_runs_step_once() {
    // A step that fails when run a second time, so a duplicate run cannot go unnoticed.
    fn once_only(conn: &Connection) -> rusqlite::Result<()> {
        ONCE_ONLY_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        conn.execute_batch("CREATE TABLE once_only (x);")
    }
    let dir = util::test_dir("concurrent");
    let path = dir.join("history.db");
    let open = || {
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        conn
    };
    let (a, b) = (open(), open());
    run_migrations(&a, &MIGRATIONS[..6]).unwrap();
    let steps = [Migration { version: 7, name: "once_only", up: once_only }];
    // A has read version 6; before it starts the step, B (the other process) upgrades the file.
    let mut b_applied = Vec::new();
    let a_applied = migrate(&a, &steps, &mut |_| b_applied = run_migrations(&b, &steps).unwrap()).unwrap();
    assert_eq!(b_applied, [7]);
    assert!(a_applied.is_empty(), "A finds the step done and skips it");
    assert_eq!(ONCE_ONLY_RUNS.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(user_version(&a).unwrap(), 7);
    let recorded: i64 = a.query_row("SELECT count(*) FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
    assert_eq!(recorded, 1);
    // The same with the real version 7 step: its row in schema_migrations is written once.
    drop((a, b));
    fs::remove_dir_all(&dir).unwrap();
    let dir = util::test_dir("concurrent7");
    let path = dir.join("history.db");
    let open = || {
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        conn
    };
    let (a, b) = (open(), open());
    run_migrations(&a, &MIGRATIONS[..6]).unwrap();
    let mut stamp = 0;
    let a_applied = migrate(&a, MIGRATIONS, &mut |version| {
        if version != 7 {
            return;
        }
        assert_eq!(run_migrations(&b, MIGRATIONS).unwrap(), (7..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
        stamp = b.query_row("SELECT applied_at FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    })
    .unwrap();
    assert!(a_applied.is_empty());
    let after: i64 = a.query_row("SELECT applied_at FROM schema_migrations WHERE version = 7", [], |r| r.get(0)).unwrap();
    assert_eq!(after, stamp, "the step's record is not rewritten");
    drop((a, b));
    fs::remove_dir_all(&dir).unwrap();
}

fn salary_with(conn: &Connection, verb: &str, key: &str, agent: &str, gross: i64) -> rusqlite::Result<usize> {
    let treasury = gross * 10 / 100;
    conn.execute(
        &format!(
            "{verb} INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
                 VALUES (?, 'salary', ?, ?, ?, ?, 'run_1', 't1', 1, 0, 1, 1, 10)"
        ),
        params![key, agent, gross, gross - treasury, treasury],
    )
}

fn salary(conn: &Connection, key: &str, agent: &str, gross: i64) -> rusqlite::Result<usize> {
    salary_with(conn, "INSERT", key, agent, gross)
}

/// A purchase paid by `agent`, or by the treasury when `agent` is `None`.
fn purchase(conn: &Connection, verb: &str, key: &str, agent: Option<&str>, gross: i64) -> rusqlite::Result<usize> {
    let (member, treasury) = if agent.is_some() { (-gross, 0) } else { (0, -gross) };
    conn.execute(
        &format!(
            "{verb} INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES (?, 'purchase', ?, ?, ?, ?, 'apparel.top.hoodie-blue', '{{}}', 1)"
        ),
        params![key, agent, gross, member, treasury],
    )
}

fn balances(conn: &Connection) -> Vec<(String, i64)> {
    conn.prepare("SELECT account, balance FROM world_balances ORDER BY account")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn rejected_with(result: rusqlite::Result<usize>, text: &str) {
    let error = result.expect_err("the statement must be rejected").to_string();
    assert!(error.contains(text), "{error}");
}

#[test]
fn ledger_trigger_opens_and_adds_to_accounts() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    salary(&conn, "salary:run_1:t1", "codex", 300).unwrap();
    assert_eq!(balances(&conn), [("member:codex".to_string(), 270), ("treasury".to_string(), 30)]);
    salary(&conn, "salary:run_1:t2", "codex", 100).unwrap();
    salary(&conn, "salary:run_1:t3", "claude", 200).unwrap();
    // The first debit of an account that exists, and of the treasury.
    purchase(&conn, "INSERT", "purchase:req-treasury", None, 50).unwrap();
    purchase(&conn, "INSERT", "purchase:req-codex", Some("codex"), 60).unwrap();
    assert_eq!(balances(&conn), [("member:claude".to_string(), 180), ("member:codex".to_string(), 300), ("treasury".to_string(), 10)]);
    // The same entry again changes nothing, however it is inserted.
    for verb in ["INSERT", "INSERT OR IGNORE", "INSERT OR REPLACE"] {
        assert_eq!(salary_with(&conn, verb, "salary:run_1:t1", "codex", 300).unwrap(), 0, "{verb}");
        assert_eq!(purchase(&conn, verb, "purchase:req-codex", Some("codex"), 60).unwrap(), 0, "{verb}");
    }
    assert_eq!(balances(&conn), [("member:claude".to_string(), 180), ("member:codex".to_string(), 300), ("treasury".to_string(), 10)]);
}

/// Inference checked for the design's trigger: `INSERT … SELECT … WHERE … ON CONFLICT` parses
/// and works inside a trigger on the bundled SQLite, but SQLite tests the CHECK on the candidate
/// row before it looks for the conflict, so that form refuses every debit of an existing account.
#[test]
fn upsert_in_a_trigger_parses_but_checks_the_candidate_row() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE l (agent TEXT, delta INTEGER);
             CREATE TABLE b (account TEXT PRIMARY KEY, balance INTEGER NOT NULL CHECK (balance >= 0));
             CREATE TRIGGER p AFTER INSERT ON l BEGIN
               INSERT INTO b(account, balance) SELECT NEW.agent, NEW.delta WHERE NEW.agent IS NOT NULL
                 ON CONFLICT(account) DO UPDATE SET balance = balance + excluded.balance;
             END;",
    )
    .unwrap();
    conn.execute("INSERT INTO l VALUES ('a', 100)", []).unwrap();
    conn.execute("INSERT INTO l VALUES ('a', 20)", []).unwrap();
    let balance: i64 = conn.query_row("SELECT balance FROM b", [], |r| r.get(0)).unwrap();
    assert_eq!(balance, 120);
    rejected_with(conn.execute("INSERT INTO l VALUES ('a', -10)", []), "CHECK constraint failed: balance >= 0");
}

fn ledger_rows(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT json_array(id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, task_title) FROM world_ledger ORDER BY id",
    )
    .unwrap()
    .query_map([], |r| r.get(0))
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

#[test]
fn ledger_is_append_only() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    salary(&conn, "salary:run_1:t1", "codex", 100).unwrap();
    purchase(&conn, "INSERT", "purchase:req-1", Some("codex"), 50).unwrap();
    let rows = ledger_rows(&conn);
    let money = balances(&conn);
    rejected_with(
        conn.execute("UPDATE world_ledger SET gross = 1000, member_delta = 900, treasury_delta = 100", []),
        "world_ledger is append-only",
    );
    rejected_with(conn.execute("UPDATE world_ledger SET task_title = 'x' WHERE id = 1", []), "world_ledger is append-only");
    rejected_with(conn.execute("UPDATE OR REPLACE world_ledger SET task_title = 'x'", []), "world_ledger is append-only");
    rejected_with(conn.execute("DELETE FROM world_ledger", []), "world_ledger is append-only");
    rejected_with(conn.execute("DELETE FROM world_ledger WHERE kind = 'purchase'", []), "world_ledger is append-only");
    // REPLACE would delete the old row without the DELETE trigger; it is skipped instead.
    assert_eq!(conn.execute("INSERT OR REPLACE INTO world_ledger SELECT * FROM world_ledger", []).unwrap(), 0);
    assert_eq!(conn.execute("REPLACE INTO world_ledger SELECT * FROM world_ledger", []).unwrap(), 0);
    assert_eq!(
        conn.execute(
            "INSERT OR REPLACE INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES (2, 'purchase:other', 'purchase', NULL, 1, 0, -1, 'i', '{}', 1)",
            [],
        )
        .unwrap(),
        0,
        "same id, new key"
    );
    assert_eq!(
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
                 VALUES ('purchase:req-1', 'purchase', 'codex', 1, -1, 0, 'i', '{}', 1)
                 ON CONFLICT(entry_key) DO UPDATE SET gross = 1",
            [],
        )
        .unwrap(),
        0,
        "an upsert is skipped before it can update"
    );
    assert_eq!(ledger_rows(&conn), rows);
    assert_eq!(balances(&conn), money);
    assert_eq!(money, [("member:codex".to_string(), 40), ("treasury".to_string(), 10)]);
}

#[test]
fn balances_never_go_negative() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    salary(&conn, "salary:run_1:t1", "codex", 100).unwrap();
    // The conflict clause of the outer INSERT cannot turn the refusal into a skipped row.
    for verb in ["INSERT", "INSERT OR IGNORE", "INSERT OR REPLACE", "INSERT OR FAIL", "INSERT OR ROLLBACK"] {
        rejected_with(purchase(&conn, verb, "purchase:too-much", Some("codex"), 91), "world balance cannot go negative");
        rejected_with(purchase(&conn, verb, "purchase:treasury", None, 11), "world balance cannot go negative");
        rejected_with(purchase(&conn, verb, "purchase:stranger", Some("nobody"), 10), "world balance cannot go negative");
    }
    assert_eq!(ledger_rows(&conn).len(), 1, "a refused purchase leaves no ledger row");
    assert_eq!(balances(&conn), [("member:codex".to_string(), 90), ("treasury".to_string(), 10)]);
    purchase(&conn, "INSERT", "purchase:exact", Some("codex"), 90).unwrap();
    purchase(&conn, "INSERT", "purchase:treasury-exact", None, 10).unwrap();
    assert_eq!(balances(&conn), [("member:codex".to_string(), 0), ("treasury".to_string(), 0)]);
    rejected_with(purchase(&conn, "INSERT", "purchase:one-more", Some("codex"), 1), "world balance cannot go negative");
    // Inside a transaction the refusal fails only that statement; the caller rolls back.
    conn.execute_batch("BEGIN").unwrap();
    salary(&conn, "salary:run_2:t1", "claude", 100).unwrap();
    rejected_with(purchase(&conn, "INSERT", "purchase:claude", Some("claude"), 91), "world balance cannot go negative");
    conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(balances(&conn), [("member:codex".to_string(), 0), ("treasury".to_string(), 0)]);
    // Written directly, the balances table refuses a negative value too.
    rejected_with(
        conn.execute("UPDATE world_balances SET balance = -1 WHERE account = 'treasury'", []),
        "CHECK constraint failed: balance >= 0",
    );
    rejected_with(conn.execute("INSERT INTO world_balances VALUES ('member:x', -5)", []), "CHECK constraint failed: balance >= 0");
}

#[test]
fn ledger_check_constraints() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    let insert = |sql: &str| {
        conn.execute(&format!("INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, item_id, request_json, created_at, treasury_pct) VALUES {sql}"), [])
    };
    // A salary whose parts do not add up to the gross.
    rejected_with(insert("('a', 'salary', 'codex', 100, 90, 9, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    // A salary that takes money away.
    rejected_with(insert("('b', 'salary', 'codex', 100, 110, -10, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    // A salary without its basis or payee.
    rejected_with(insert("('c', 'salary', 'codex', 100, 90, 10, 'r', 't', NULL, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    rejected_with(insert("('d', 'salary', NULL, 100, 90, 10, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    // Tiers outside 1..3.
    rejected_with(insert("('e', 'salary', 'codex', 400, 360, 40, 'r', 't', 4, 0, 4, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    // A purchase that charges both sides.
    rejected_with(
        insert("('f', 'purchase', 'codex', 100, -100, -100, NULL, NULL, NULL, NULL, NULL, 'i', '{}', 1, NULL)"),
        "CHECK constraint failed",
    );
    // A treasury purchase charged to a member, and one without its item.
    rejected_with(
        insert("('g', 'purchase', NULL, 100, -100, 0, NULL, NULL, NULL, NULL, NULL, 'i', '{}', 1, NULL)"),
        "CHECK constraint failed",
    );
    rejected_with(
        insert("('h', 'purchase', NULL, 100, 0, -100, NULL, NULL, NULL, NULL, NULL, NULL, '{}', 1, NULL)"),
        "CHECK constraint failed",
    );
    // Nothing for nothing, and unknown kinds (there is no 'grant').
    rejected_with(insert("('i', 'salary', 'codex', 0, 0, 0, 'r', 't', 1, 0, 1, NULL, NULL, 1, 10)"), "CHECK constraint failed");
    rejected_with(
        insert("('j', 'grant', NULL, 1000, 0, 1000, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 1, NULL)"),
        "CHECK constraint failed",
    );
    let entries: i64 = conn.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap();
    assert_eq!(entries, 0);
    assert!(balances(&conn).is_empty());
}

#[test]
fn equipment_slots_and_owners_are_checked() {
    let conn = migrated_to(LATEST_SCHEMA_VERSION);
    salary(&conn, "salary:run_1:t1", "codex", 300).unwrap();
    purchase(&conn, "INSERT", "purchase:hoodie", Some("codex"), 200).unwrap();
    conn.execute("INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000001', 'apparel.top.hoodie-blue', 'member:codex', 2, 1)", [])
        .unwrap();
    rejected_with(
        conn.execute("INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_0000000000000002', 'x', 'treasury', 99, 1)", []),
        "FOREIGN KEY constraint failed",
    );
    for slot in ["top", "bottom", "head", "face", "desk"] {
        conn.execute(
            "INSERT OR REPLACE INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
            [slot],
        )
        .unwrap();
    }
    for slot in ["accessory", "character", ""] {
        rejected_with(
            conn.execute(
                "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, 'own_0000000000000001', 1)",
                [slot],
            ),
            "CHECK constraint failed",
        );
    }
    rejected_with(
        conn.execute("INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', 'head', 'own_missing', 1)", []),
        "FOREIGN KEY constraint failed",
    );
}

#[test]
fn noise_matches_the_shared_rule() {
    assert!(is_timeline_noise("任务未通过质检"));
    assert!(is_timeline_noise("已触发第 2 次返工"));
    assert!(is_timeline_noise("触发第12次返工"));
    assert!(!is_timeline_noise("触发第次返工"));
    assert!(!is_timeline_noise("普通消息"));
}

const TEST_LEGACY_KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";

fn legacy_database_with_key(name: &str, version: usize) -> (util::TestDir, PathBuf) {
    let dir = util::test_dir(name);
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        run_migrations(&conn, &MIGRATIONS[..version]).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES ('prov_legacy', 'legacy', 'openai-compatible', 'https://api.example.invalid/v1', ?, '[]', 1, 1)",
            [TEST_LEGACY_KEY],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers (id, name, type, base_url, api_key, models_json, is_verified, updated_at) VALUES ('prov_empty', 'empty', 'openai-compatible', 'https://api.example.invalid/v1', '', '[]', 1, 1)",
            [],
        )
        .unwrap();
    }
    (dir, path)
}

fn bytes_contain(path: &Path, needle: &[u8]) -> bool {
    fs::read(path).map(|bytes| bytes.windows(needle.len()).any(|w| w == needle)).unwrap_or(false)
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_files_recursive(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn assert_sealed_state(dir: &Path, db_path: &Path, backup: &Path, expected_backup_version: i64) {
    let key_file = dir.join("secret.key");
    let master_key = fs::read(&key_file).unwrap();
    let mut all_files = Vec::new();
    collect_files_recursive(dir, &mut all_files);
    for file in &all_files {
        if file == &key_file {
            continue;
        }
        assert!(!bytes_contain(file, TEST_LEGACY_KEY.as_bytes()), "plaintext key found in {}", file.display());
    }
    assert!(bytes_contain(backup, crate::secret::PREFIX_V1.as_bytes()), "sealed prefix missing in {}", backup.display());
    assert!(!bytes_contain(backup, &master_key), "master key bytes found in {}", backup.display());

    let secrets = crate::secret::SecretBox::new(key_file);
    for (label, target) in [("main", db_path), ("backup", backup)] {
        let conn = Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let raw_legacy: String = conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_legacy'", [], |r| r.get(0)).unwrap();
        let raw_empty: String = conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_empty'", [], |r| r.get(0)).unwrap();
        assert!(crate::secret::is_sealed(&raw_legacy), "{label} prov_legacy should be sealed");
        assert_eq!(secrets.open_or_empty("prov_legacy", &raw_legacy), TEST_LEGACY_KEY, "{label} prov_legacy");
        assert_eq!(raw_empty, "", "{label} prov_empty");
        if label == "backup" {
            assert_eq!(user_version(&conn).unwrap(), expected_backup_version);
            let title: String = conn.query_row("SELECT title FROM sessions WHERE id = 's1'", [], |r| r.get(0)).unwrap();
            assert_eq!(title, "旧");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "backup permissions should be 0600, got {:o}", mode);
    }
}

// TS: secret-storage.test.ts — legacy plaintext rows are encrypted on start, idempotently, and leave no plaintext in the file or a later backup
#[test]
fn upgrade_from_v4_and_v5_leaves_no_plaintext_key_in_any_file() {
    for version in [4usize, 5usize] {
        let (dir, path) = legacy_database_with_key(&format!("seal-upgrade-v{version}"), version);
        let backup = backup_path(&path, version as i64);
        let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));

        // Start sequence matching main.rs: open_database -> seal_legacy_keys -> close -> seal_backups.
        let opened = open_database(&dir).unwrap();
        assert_eq!(opened.previous_version, Some(version as i64));
        assert_eq!(opened.backup.as_deref(), Some(backup.as_path()));
        assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
        drop(opened);
        assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1, "v{version}");

        assert_sealed_state(&dir, &path, &backup, version as i64);

        // Idempotent: a second start does not rewrite the backup.
        let backup_bytes = fs::read(&backup).unwrap();
        let opened2 = open_database(&dir).unwrap();
        assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &secrets).unwrap(), 0);
        drop(opened2);
        assert_eq!(crate::repo::seal_backups(&dir, &secrets), 0, "v{version} second start");
        assert_eq!(fs::read(&backup).unwrap(), backup_bytes, "v{version} backup bytes changed on second start");
        fs::remove_dir_all(&dir).unwrap();
    }
}

// PF1: 以前 Rust 升级留下的明文备份
#[test]
fn an_existing_plaintext_backup_is_sealed_on_the_next_start() {
    let (dir, path) = legacy_database_with_key("seal-existing-bak", 4);
    let backup = backup_path(&path, 4);
    let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));

    // Simulate older Rust start: open_database + seal_legacy_keys, without seal_backups.
    let opened = open_database(&dir).unwrap();
    assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
    drop(opened);
    assert!(bytes_contain(&backup, TEST_LEGACY_KEY.as_bytes()), "older behavior leaves plaintext in backup");

    // Empirical check: read-only open of VACUUM INTO backup creates no side files and is not WAL.
    let before_names = names_in(&dir);
    {
        let ro = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).unwrap();
        let mode: String = ro.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "delete", "VACUUM INTO backup should use delete journal mode, got {mode}");
    }
    assert_eq!(names_in(&dir), before_names, "read-only open of backup must not create side files");

    // Empirical check: truncate_wal on a MEMORY journal-mode temp copy returns true without error.
    {
        let probe = dir.join("probe-memory.db");
        let probe_conn = Connection::open(&probe).unwrap();
        probe_conn.execute_batch("PRAGMA journal_mode = MEMORY; CREATE TABLE t (x);").unwrap();
        assert!(crate::repo::truncate_wal(&probe_conn), "truncate_wal on MEMORY journal mode should be a harmless no-op");
        drop(probe_conn);
        fs::remove_file(&probe).unwrap();
    }

    // Next start seals the existing backup.
    let opened2 = open_database(&dir).unwrap();
    assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &secrets).unwrap(), 0);
    drop(opened2);
    assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1);

    assert_sealed_state(&dir, &path, &backup, 4);
    fs::remove_dir_all(&dir).unwrap();
}

// PF1: 封存失败不丢数据
#[test]
fn a_seal_failure_leaves_database_and_backup_untouched() {
    let (dir, path) = legacy_database_with_key("seal-failure", 4);
    let backup = backup_path(&path, 4);
    let key_path = dir.join("secret.key");
    // Make secret.key unusable by placing a directory at its path.
    fs::create_dir(&key_path).unwrap();

    let opened = open_database(&dir).unwrap();
    assert!(backup.exists());
    let backup_before = fs::read(&backup).unwrap();
    let bad_secrets = crate::secret::SecretBox::new(key_path.clone());
    assert!(crate::repo::seal_legacy_keys(&opened.conn, &bad_secrets).is_err());
    let stored_main: String = opened.conn.query_row("SELECT api_key FROM providers WHERE id = 'prov_legacy'", [], |r| r.get(0)).unwrap();
    assert_eq!(stored_main, TEST_LEGACY_KEY);
    drop(opened);

    // Even if seal_backups is called with an unusable key, it leaves backup untouched and no temp/journal files.
    assert_eq!(crate::repo::seal_backups(&dir, &bad_secrets), 0);
    assert_eq!(fs::read(&backup).unwrap(), backup_before);
    for name in names_in(&dir) {
        assert!(!name.ends_with(".tmp") && !name.ends_with("-journal"), "unexpected leftover file: {name}");
    }

    // Restore normal key path and run the start sequence again.
    fs::remove_dir(&key_path).unwrap();
    let good_secrets = crate::secret::SecretBox::new(key_path);
    let opened2 = open_database(&dir).unwrap();
    assert_eq!(crate::repo::seal_legacy_keys(&opened2.conn, &good_secrets).unwrap(), 1);
    drop(opened2);
    assert_eq!(crate::repo::seal_backups(&dir, &good_secrets), 1);

    assert_sealed_state(&dir, &path, &backup, 4);
    fs::remove_dir_all(&dir).unwrap();
}

// PF1: TS 的回退备份不动
#[test]
fn the_typescript_pre_1_7_0_backup_is_never_touched() {
    let (dir, path) = legacy_database_with_key("seal-pre-170", 4);
    let pre_backup = dir.join("history.db.pre-1.7.0.bak");
    {
        let source = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        source.execute("VACUUM INTO ?", [pre_backup.to_string_lossy().as_ref()]).unwrap();
    }
    assert!(bytes_contain(&pre_backup, TEST_LEGACY_KEY.as_bytes()));
    let pre_bytes = fs::read(&pre_backup).unwrap();

    let secrets = crate::secret::SecretBox::new(dir.join("secret.key"));
    let opened = open_database(&dir).unwrap();
    assert_eq!(crate::repo::seal_legacy_keys(&opened.conn, &secrets).unwrap(), 1);
    drop(opened);
    assert_eq!(crate::repo::seal_backups(&dir, &secrets), 1);

    assert_eq!(fs::read(&pre_backup).unwrap(), pre_bytes, "history.db.pre-1.7.0.bak must never be modified");
    fs::remove_dir_all(&dir).unwrap();
}

// TS: secret-storage.test.ts — data directory, database, WAL, backup, key and log files are owner-only on POSIX
#[cfg(unix)]
#[test]
fn database_wal_and_shm_files_are_owner_only_on_posix() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::util::test_dir("db-wal-mode");
    let opened = open_database(&dir).unwrap();
    // Perform a write so SQLite materializes -wal and -shm files, then reopen to verify tightening.
    opened.conn.execute("INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES ('k', '1', 1)", []).unwrap();
    let db_path = dir.join("history.db");
    let wal_path = sibling(&db_path, "-wal");
    let shm_path = sibling(&db_path, "-shm");
    assert!(wal_path.exists(), "-wal file must exist while connection is open");
    assert!(shm_path.exists(), "-shm file must exist while connection is open");
    for path in [&db_path, &wal_path, &shm_path] {
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 for {}", path.display());
    }
    drop(opened);
}
