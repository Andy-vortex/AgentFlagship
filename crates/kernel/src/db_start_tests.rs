//! Several processes open one `history.db` at once, or one is ended on the way. The processes are this
//! test program again (`one_start`): they say each place they reach in `open_database`, and can be held
//! or killed there. What they leave is compared with what one undisturbed process leaves.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use super::*;

/// Only against a hanging test; says nothing about how fast a start is.
const HANG_GUARD: Duration = Duration::from_secs(120);
const DIR: &str = "AF_DB_START_DIR";
const STOP_AT: &str = "AF_DB_START_STOP_AT";

/// One line of a process to the test: `db: <what>`.
fn say(what: &str) {
    println!("\ndb: {what}");
}

/// Waits for the test's next line; none any more means: end.
fn next_line() -> bool {
    std::io::stdin().read_line(&mut String::new()).unwrap() > 0
}

pub(super) fn reached(place: &str) {
    if std::env::var_os(DIR).is_some() {
        say(&format!("at {place}"));
        if std::env::var(STOP_AT).is_ok_and(|at| at == place) {
            next_line();
        }
    }
}

type Fault = Box<dyn FnMut(&str) -> i32>;

thread_local! {
    /// What SQLite is to answer at a place (`wait`: before every attempt that is waited for, `copy`: before
    /// the backup is copied); 0 for nothing. Only for `open_database` on the thread of the test.
    static FAULT: std::cell::RefCell<Option<Fault>> = const { std::cell::RefCell::new(None) };
    /// The longest time in milliseconds SQLite was told to wait.
    static LONGEST: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

pub(super) fn fault(place: &str, conn: &Connection) -> rusqlite::Result<()> {
    if place == "wait" {
        let told = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        LONGEST.set(LONGEST.get().max(told));
    }
    match FAULT.with_borrow_mut(|fault| fault.as_mut().map_or(0, |fault| fault(place))) {
        0 => Ok(()),
        code => Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)),
    }
}

/// `open_database` while SQLite fails as `fault` says.
fn open_with(dir: &Path, fault: impl FnMut(&str) -> i32 + 'static) -> Result<Opened, OpenError> {
    FAULT.set(Some(Box::new(fault)));
    let opened = open_database(dir);
    FAULT.set(None);
    opened
}

/// Not a test of its own: with a folder in the environment it is one start, held at `ready` first.
#[test]
fn one_start() {
    let Some(dir) = std::env::var_os(DIR) else { return };
    say("at ready");
    next_line();
    match open_database(Path::new(&dir)) {
        Ok(opened) => {
            say(&format!("opened {:?}", opened.applied));
            next_line();
        }
        Err(error) => say(&format!("refused {error}")),
    }
}

struct Start {
    child: Child,
    input: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
}

impl Start {
    /// A process that is at `ready`.
    fn new(dir: &Path, stop_at: &str) -> Start {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "db::start_tests::one_start", "--nocapture"])
            .env(DIR, dir)
            .env(STOP_AT, stop_at)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (input, output) = (child.stdin.take(), child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Some(what) = line.strip_prefix("db: ") {
                    let _ = sender.send(what.to_string());
                }
            }
        });
        let start = Start { child, input, lines };
        start.until("at ready");
        start
    }

    fn go(&mut self) {
        self.input.as_mut().unwrap().write_all(b"go\n").unwrap();
    }

    /// Reads on until the line that starts with `wanted`.
    fn until(&self, wanted: &str) -> String {
        let mut seen = Vec::new();
        loop {
            match self.lines.recv_timeout(HANG_GUARD) {
                Ok(line) if line.starts_with(wanted) => return line,
                Ok(line) if line.starts_with("refused") => panic!("waited for `{wanted}`: {line}"),
                Ok(line) => seen.push(line),
                Err(error) => panic!("no `{wanted}` ({error}) after {seen:?}"),
            }
        }
    }

    /// The steps this process applied, once it has the database open.
    fn opened(&self) -> String {
        self.until("opened").split_off("opened ".len())
    }

    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    fn end(mut self) {
        drop(self.input.take());
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `history.db` as a kernel of `version` left it, with a session and a message; at 0 there is none.
fn older(name: &str, version: usize) -> (util::TestDir, PathBuf) {
    let dir = util::test_dir(name);
    let path = dir.join("history.db");
    if version > 0 {
        let conn = Connection::open(&path).unwrap();
        configure(&conn).unwrap();
        run_migrations(&conn, &MIGRATIONS[..version]).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s1', '旧', '/w', 'claude', 1, 1);
             INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('m1', 's1', 'user', 'USER_TEXT', '迁移前的消息', 2);",
        )
        .unwrap();
    }
    (dir, path)
}

/// All that a start leaves behind: the version, every object, every row but for the times of this
/// start, and the backups with their versions.
fn left_in(dir: &Path) -> Vec<String> {
    let conn = Connection::open(dir.join("history.db")).unwrap();
    let check: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    let mut left = vec![format!("version {} {check}", user_version(&conn).unwrap())];
    let read = |sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    // Which tables of the planner there are depends on what else runs.
    left.extend(read(
        "SELECT type || ' ' || name || ' ' || coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_stat%' ORDER BY type, name",
    ));
    for table in read("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_stat%' ORDER BY name") {
        let columns = read(&format!(
            "SELECT name FROM pragma_table_info('{table}') WHERE name NOT IN ('applied_at', 'economy_started_at', 'updated_at', 'created_at')"
        ));
        let row = columns.iter().map(|c| format!("quote(\"{c}\")")).collect::<Vec<_>>().join(" || ',' || ");
        left.extend(read(&format!("SELECT {row} FROM \"{table}\"")).into_iter().map(|row| format!("{table}: {row}")));
    }
    for name in fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.ends_with(".bak")) {
        left.push(format!("backup {name} {:?}", header_version(&dir.join(&name)).unwrap()));
    }
    left.sort();
    left
}

/// What one start alone leaves.
fn alone(version: usize) -> Vec<String> {
    let (dir, _) = older(&format!("start-alone-{version}"), version);
    let mut only = Start::new(&dir, "");
    only.go();
    assert_eq!(only.opened(), every_step(version));
    only.end();
    left_in(&dir)
}

fn every_step(from: usize) -> String {
    format!("{:?}", MIGRATIONS[from..].iter().map(|m| m.version).collect::<Vec<_>>())
}

/// The places a start of `version` comes by, and whether it has the write lock there.
fn places(version: usize) -> Vec<(String, bool)> {
    let mut places = vec![("file".to_string(), false), ("wal".into(), false), ("begin".into(), false), ("locked".into(), true)];
    if version > 0 {
        places.push(("copied".into(), true));
    }
    places.push(("backed-up".into(), true));
    places.extend(MIGRATIONS[version..].iter().map(|m| (format!("step-{}", m.version), true)));
    places.extend([("migrated".into(), true), ("committed".into(), false)]);
    places
}

/// New, the oldest with data, the oldest release, the last of the TypeScript kernel, one step behind.
const FROM: [usize; 5] = [0, 1, 4, 6, 11];

#[test]
fn a_start_killed_anywhere_is_made_good_by_the_next() {
    for version in FROM {
        let whole = alone(version);
        for (place, locked) in places(version) {
            let (dir, path) = older("start-killed", version);
            let mut killed = Start::new(&dir, &place);
            killed.go();
            killed.until(&format!("at {place}"));
            if locked {
                // Nobody writes from the backup to the last step: it would be missing in the backup.
                let other = Connection::open(&path).unwrap();
                other.busy_timeout(Duration::ZERO).unwrap();
                let error = other.execute_batch("BEGIN IMMEDIATE;").expect_err(&place);
                assert_eq!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy), "{version}, {place}");
            }
            killed.kill();
            let mut next = Start::new(&dir, "");
            next.go();
            assert_eq!(next.opened(), if place == "committed" { "[]".into() } else { every_step(version) }, "{version}, {place}");
            next.end();
            assert_eq!(left_in(&dir), whole, "from {version}, killed at {place}");
        }
    }
}

#[test]
fn a_start_that_meets_another_anywhere_is_as_good_as_alone() {
    for version in FROM {
        let whole = alone(version);
        for (place, locked) in places(version) {
            for killed in [false, true] {
                let what = format!("from {version}, the first at {place}, killed: {killed}");
                let (dir, _) = older("start-met", version);
                let (mut first, mut second) = (Start::new(&dir, &place), Start::new(&dir, ""));
                first.go();
                first.until(&format!("at {place}"));
                second.go();
                let mut applied = Vec::new();
                if locked {
                    // It is about to wait for the first one.
                    second.until("at begin");
                } else {
                    applied.push(second.opened());
                }
                if killed {
                    first.kill();
                } else {
                    first.go();
                    applied.push(first.opened());
                    first.end();
                }
                if locked {
                    applied.push(second.opened());
                }
                second.end();
                applied.retain(|steps| steps != "[]");
                let expected = if killed && place == "committed" { vec![] } else { vec![every_step(version)] };
                assert_eq!(applied, expected, "one of them does every step: {what}");
                assert_eq!(left_in(&dir), whole, "{what}");
            }
        }
    }
}

#[test]
fn starts_let_go_together_do_every_step_once() {
    for version in [0, 1, 4, 11, 12] {
        let whole = alone(version);
        for round in 0..4 {
            let (dir, _) = older("start-together", version);
            let mut starts: Vec<Start> = (0..8).map(|_| Start::new(&dir, "")).collect();
            starts.iter_mut().for_each(Start::go);
            let mut applied: Vec<String> = starts.iter().map(Start::opened).collect();
            starts.into_iter().for_each(Start::end);
            applied.retain(|steps| steps != "[]");
            assert_eq!(applied, if version == 12 { vec![] } else { vec![every_step(version)] }, "from {version}, round {round}");
            assert_eq!(left_in(&dir), whole, "from {version}, round {round}");
        }
    }
}

const TAKEN: &str = "历史数据库正被另一个程序占用（通常是另一个 AgentFlagship 内核正在准备数据），等了 5 秒还没有轮到，已停止启动；本次启动没有改动数据，请稍后再试";

#[test]
fn a_start_that_waited_in_vain_says_who_has_the_database() {
    let (dir, path) = older("start-taken", 11);
    let holder = Connection::open(&path).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let asked = Instant::now();
    LONGEST.set(0);
    let error = open_database(&dir).err().expect("nobody lets it in");
    assert!((1..=5000).contains(&LONGEST.get()), "nor may it wait longer than it says: {} ms", LONGEST.get());
    // Not about speed: the sentence says how long it waited.
    assert!(asked.elapsed() >= busy::DEFAULT_BUSY_TIMEOUT, "it did not wait as long as it says");
    assert_eq!(error.to_string(), TAKEN);
    holder.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(user_version(&holder).unwrap(), 11);
    assert!(!backup_path(&path, 11).exists());
    drop(holder);
    assert_eq!(open_database(&dir).unwrap().applied, [12]);
}

/// At the latest version a start needs no lock, so a long write of another process does not stop it.
#[test]
fn a_database_at_the_latest_version_opens_while_another_process_writes() {
    let (dir, path) = older("start-written", 12);
    let holder = Connection::open(&path).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE;").unwrap();
    let mut start = Start::new(&dir, "");
    start.go();
    let lines = std::iter::from_fn(|| start.lines.recv_timeout(HANG_GUARD).ok());
    let seen: Vec<_> = lines.take_while(|line| !line.starts_with("opened")).collect();
    assert_eq!(seen, ["at file", "at wal", "at committed"], "it does not ask for the write lock (`begin`)");
}

#[test]
fn a_step_that_fails_takes_the_whole_upgrade_back() {
    let (dir, path) = older("start-fails", 6);
    // Step 9 refuses to rebuild a table that something it does not know refers to.
    Connection::open(&path).unwrap().execute_batch("CREATE VIEW mine AS SELECT 'world_ledger' AS x;").unwrap();
    let error = open_database(&dir).err().expect("step 9 refuses").to_string();
    assert!(error.starts_with("迁移到版本 9 失败") && error.contains("view mine"), "{error}");
    let conn = Connection::open(&path).unwrap();
    assert_eq!(user_version(&conn).unwrap(), 6);
    let world: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master WHERE name LIKE 'world_%' OR name = 'local_projects'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(world, 0, "steps 7 and 8 are gone too");
    conn.execute_batch("DROP VIEW mine;").unwrap();
    drop(conn);
    assert_eq!(open_database(&dir).unwrap().applied, [7, 8, 9, 10, 11, 12]);
}

#[test]
fn a_database_somebody_made_gets_its_backup_even_without_a_table() {
    let dir = util::test_dir("start-empty");
    let path = dir.join("history.db");
    Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (id INTEGER); DROP TABLE t;").unwrap();
    let opened = open_database(&dir).unwrap();
    assert_eq!((opened.previous_version, opened.applied.len()), (Some(0), LATEST_SCHEMA_VERSION as usize));
    assert_eq!(header_version(&backup_path(&path, 0)).unwrap(), Some(0));
}

fn backups(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.retain(|name| name.contains(".bak"));
    names.sort();
    names
}

fn messages(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn.prepare("SELECT content FROM messages ORDER BY timestamp, id").unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// An upgrade fails, the user goes on with the older program, a later upgrade succeeds, and the user goes
/// back as docs/OPERATIONS.md says: what was written in between is there.
#[test]
fn going_back_after_a_second_upgrade_loses_nothing_from_before_it() {
    let (dir, path) = older("start-back", 6);
    let old_program = |sql: &str| Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    let write = |id: &str, at: i64| {
        old_program(&format!(
            "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('{id}', 's1', 'user', 'USER_TEXT', '{id}', {at});"
        ));
    };
    old_program("CREATE VIEW mine AS SELECT 'world_ledger' AS x;");
    for _ in 0..3 {
        assert!(open_database(&dir).is_err(), "step 9 refuses");
        assert_eq!(backups(&dir), ["history.db.schema-v6.bak"], "nothing has changed: one backup is enough");
    }
    let first = fs::read(backup_path(&path, 6)).unwrap();
    write("m2", 3);
    assert!(open_database(&dir).is_err());
    write("m3", 4);
    old_program("DROP VIEW mine;");
    let opened = open_database(&dir).unwrap();
    assert_eq!(opened.backup.as_deref(), Some(dir.join("history.db.schema-v6.3.bak").as_path()));
    drop(opened);
    assert_eq!(backups(&dir), ["history.db.schema-v6.2.bak", "history.db.schema-v6.3.bak", "history.db.schema-v6.bak"]);
    assert_eq!(fs::read(backup_path(&path, 6)).unwrap(), first, "the first one is as it was");
    write("m4", 5);

    // The one with the highest number, as history.db.
    let restore = |name: &str| {
        for suffix in ["-wal", "-shm"] {
            let _ = fs::remove_file(sibling(&path, suffix));
        }
        fs::copy(dir.join(name), &path).unwrap();
    };
    restore("history.db.schema-v6.3.bak");
    assert_eq!(user_version(&Connection::open(&path).unwrap()).unwrap(), 6);
    assert_eq!(messages(&path), ["迁移前的消息", "m2", "m3"], "all from before the upgrade, and nothing from after it");

    // Upgraded from an older one again: the highest number is still the one of the last upgrade.
    restore("history.db.schema-v6.2.bak");
    old_program("DROP VIEW mine;");
    assert_eq!(open_database(&dir).unwrap().backup.as_deref(), Some(dir.join("history.db.schema-v6.4.bak").as_path()));
    assert_eq!(messages(&dir.join("history.db.schema-v6.4.bak")), ["迁移前的消息", "m2"]);
}

/// What was written after the first backup is taken back again: the copy is the same as the first backup, but
/// the last one is the second, and that is the one the user would take.
#[test]
fn a_copy_that_only_an_older_backup_equals_is_kept_too() {
    let (dir, path) = older("start-same-as-older", 6);
    let old_program = |sql: &str| Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    old_program("CREATE VIEW mine AS SELECT 'world_ledger' AS x;");
    assert!(open_database(&dir).is_err(), "step 9 refuses");
    old_program(
        "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('m2', 's1', 'user', 'USER_TEXT', 'm2', 3);",
    );
    assert!(open_database(&dir).is_err());
    old_program("DELETE FROM messages WHERE id = 'm2';");
    assert!(open_database(&dir).is_err());
    let backup = |name: &str| fs::read(dir.join(name)).unwrap();
    assert_eq!(backups(&dir), ["history.db.schema-v6.2.bak", "history.db.schema-v6.3.bak", "history.db.schema-v6.bak"]);
    assert!(backup("history.db.schema-v6.3.bak") == backup("history.db.schema-v6.bak"), "the case this test is for");
}

/// Half a backup under the right name (the disk was full, somebody copied it) is not taken for a backup.
#[test]
fn a_cut_off_backup_does_not_stand_in_for_one() {
    let (dir, path) = older("start-half", 11);
    Connection::open(&path)
        .unwrap()
        .execute_batch("VACUUM INTO 'whole'".replace("whole", &dir.join("whole").to_string_lossy()).as_str())
        .unwrap();
    let whole = fs::read(dir.join("whole")).unwrap();
    fs::write(backup_path(&path, 11), &whole[..whole.len() / 2]).unwrap();
    assert!(open_database(&dir).unwrap().backup.is_some());
    assert_eq!(fs::read(dir.join("history.db.schema-v11.2.bak")).unwrap(), whole);
}

#[test]
fn a_new_database_gets_no_backup() {
    let (dir, _) = older("start-new", 0);
    let opened = open_database(&dir).unwrap();
    assert_eq!((opened.previous_version, opened.backup), (None, None), "there is nothing to go back to");
    assert!(backups(&dir).is_empty(), "{:?}", backups(&dir));
}

#[test]
fn a_copy_the_disk_does_not_take_stops_the_upgrade() {
    let (dir, path) = older("start-copy-full", 11);
    for code in [rusqlite::ffi::SQLITE_FULL, rusqlite::ffi::SQLITE_IOERR_WRITE] {
        let error = open_with(&dir, move |place| if place == "copy" { code } else { 0 }).err().unwrap().to_string();
        assert!(error.starts_with("升级前备份失败，已停止启动，请检查磁盘和权限"), "{error}");
        assert!(backups(&dir).is_empty(), "{:?}", backups(&dir));
        assert_eq!(user_version(&Connection::open(&path).unwrap()).unwrap(), 11);
    }
}

/// A newer program upgrades the database between the look at the version and the lock.
#[test]
fn a_database_that_became_newer_meanwhile_is_left_alone() {
    let (dir, path) = older("start-newer", 11);
    let mut start = Start::new(&dir, "begin");
    start.go();
    start.until("at begin");
    Connection::open(&path).unwrap().execute_batch("PRAGMA user_version = 13;").unwrap();
    start.go();
    let mut lines = std::iter::from_fn(|| start.lines.recv_timeout(HANG_GUARD).ok());
    let end = lines.find(|line| !line.starts_with("at ")).unwrap();
    assert!(end.starts_with("refused 数据库版本 13 高于本内核支持的版本"), "{end}");
    assert!(backups(&dir).is_empty(), "{:?}", backups(&dir));
    assert_eq!(user_version(&Connection::open(&path).unwrap()).unwrap(), 13);
}

const DISK: &str = "请检查磁盘和权限";

#[test]
fn a_damaged_file_a_disk_and_another_kernel_are_told_apart() {
    // Not a database, and one whose pages are overwritten.
    let dir = util::test_dir("start-no-db");
    let path = dir.join("history.db");
    fs::write(&path, vec![b'x'; 8192]).unwrap();
    let error = open_database(&dir).err().unwrap().to_string();
    assert!(error.starts_with("历史数据库已损坏，或者不是数据库文件，已停止启动。请不要删除它") && !error.contains(DISK), "{error}");
    assert_eq!(fs::read(&path).unwrap(), vec![b'x'; 8192], "left as it is");
    let (dir, path) = older("start-damaged", 11);
    let mut bytes = fs::read(&path).unwrap();
    bytes[100..].fill(0xff);
    fs::write(&path, &bytes).unwrap();
    let error = open_database(&dir).err().unwrap().to_string();
    assert!(error.starts_with("历史数据库已损坏") && !error.contains(DISK), "{error}");
    assert_eq!(fs::read(&path).unwrap(), bytes, "left as it is");
    // Something that cannot be opened as a file.
    let dir = util::test_dir("start-no-file");
    fs::create_dir(dir.join("history.db")).unwrap();
    let error = open_database(&dir).err().unwrap().to_string();
    assert!(error.starts_with("无法读写历史数据库，已停止启动，请检查磁盘和权限"), "{error}");
    // A file in the place of the backup.
    let (dir, path) = older("start-no-backup", 11);
    fs::write(backup_path(&path, 11), "mine").unwrap();
    let error = open_database(&dir).err().unwrap().to_string();
    assert!(error.contains("不是有效的备份文件") && error.contains("数据没有被改动") && !error.contains(DISK), "{error}");
    assert_eq!(user_version(&Connection::open(&path).unwrap()).unwrap(), 11);
    // What cannot be brought about here: the codes, in the steps as well as before them.
    for (code, sentence) in [
        (rusqlite::ffi::SQLITE_FULL, DISK),
        (rusqlite::ffi::SQLITE_IOERR, DISK),
        (rusqlite::ffi::SQLITE_READONLY, DISK),
        (rusqlite::ffi::SQLITE_BUSY, TAKEN),
        (rusqlite::ffi::SQLITE_PROTOCOL, TAKEN),
        (rusqlite::ffi::SQLITE_CORRUPT, "历史数据库已损坏"),
    ] {
        let error = || rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        for told in [OpenError::Sql(error()), OpenError::Migration(MigrationError::Sql { version: 9, error: error() })] {
            let told = told.to_string();
            assert!(told.contains(sentence), "{code}: {told}");
            assert_eq!(told.contains(DISK), sentence == DISK, "{code}: {told}");
        }
    }
}

/// A program that opens the file and lets nobody else at it, as a virus scanner may for a moment.
#[cfg(windows)]
#[test]
fn a_file_another_program_keeps_to_itself_is_no_matter_of_the_disk() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, path) = older("start-held", 11);
    let hold = || fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    let held = hold();
    let error = open_database(&dir).err().unwrap().to_string();
    assert!(error.starts_with("历史数据库的文件正被别的程序打开着") && !error.contains(DISK), "{error}");
    drop(held);
    // Nor are the two files next to it.
    for suffix in ["-wal", "-shm"] {
        let (dir, path) = older("start-held-next", 11);
        fs::write(sibling(&path, suffix), "").unwrap();
        let _held = fs::OpenOptions::new().read(true).share_mode(0).open(sibling(&path, suffix)).unwrap();
        assert_eq!(open_database(&dir).err().unwrap().to_string(), error, "{suffix}");
    }
    // The same for the backup of an earlier start.
    let backup = backup_path(&path, 11);
    fs::write(&backup, "whatever").unwrap();
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(&backup).unwrap();
    assert_eq!(open_database(&dir).err().unwrap().to_string(), error);
    drop(held);
    fs::remove_file(&backup).unwrap();
    // For a moment only: SQLite tries again by itself.
    let held = hold();
    let opened = std::thread::scope(|scope| {
        let opening = scope.spawn(|| open_database(&dir).map(|opened| opened.applied).map_err(|e| e.to_string()));
        std::thread::sleep(Duration::from_millis(100));
        drop(held);
        opening.join().unwrap()
    });
    assert_eq!(opened.unwrap(), [12]);
}

/// What a process that was just ended leaves for a moment: `-shm` is mapped into its memory, and it has no
/// lock on it any more. Here another SQLite database lies under that name, mapped by its connection.
#[cfg(windows)]
fn mapped_shm(path: &Path) -> Connection {
    let other = path.with_file_name("other.db");
    let conn = Connection::open(&other).unwrap();
    conn.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (zeroblob(40000));").unwrap();
    fs::hard_link(&other, sibling(path, "-shm")).unwrap();
    conn.query_row("PRAGMA mmap_size = 1000000", [], |row| row.get::<_, i64>(0)).unwrap();
    conn.query_row("SELECT length(hex(x)) FROM t", [], |row| row.get::<_, i64>(0)).unwrap();
    let error = fs::OpenOptions::new().write(true).open(&other).unwrap().set_len(0).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(1224), "it is mapped");
    conn
}

#[cfg(windows)]
#[test]
fn a_start_waits_until_an_ended_process_is_gone() {
    let (dir, path) = older("start-mapped", 11);
    let mut mapped = Some(mapped_shm(&path));
    let mut attempts = 0;
    let opened = open_with(&dir, move |place| {
        attempts += i32::from(place == "wait");
        if attempts == 4 {
            mapped.take();
        }
        0
    });
    assert_eq!(opened.unwrap().applied, [12]);
}

#[cfg(windows)]
#[test]
fn a_mapped_file_that_stays_and_a_disk_that_fails_are_told_apart() {
    const ENDED: &str = "历史数据库的文件正被别的程序打开着，不让本程序读写（常见的是杀毒、备份或同步软件，或刚结束、还没退干净的内核），已停止启动；本次启动没有改动数据，请稍后再试";
    let (dir, path) = older("start-stays-mapped", 11);
    let mapped = mapped_shm(&path);
    let asked = Instant::now();
    assert_eq!(open_database(&dir).err().unwrap().to_string(), ENDED);
    assert!(asked.elapsed() >= busy::DEFAULT_BUSY_TIMEOUT, "it did not wait");
    drop(mapped);
    assert_eq!(open_database(&dir).unwrap().applied, [12]);
    // The same answer of SQLite, and nobody has the file: that does not get better by waiting.
    let (dir, path) = older("start-truncate-fails", 11);
    fs::write(sibling(&path, "-shm"), vec![0; 32768]).unwrap();
    let before = fs::read(&path).unwrap();
    let truncate = |place: &str| if place == "wait" { rusqlite::ffi::SQLITE_IOERR_TRUNCATE } else { 0 };
    let asked = Instant::now();
    let error = open_with(&dir, truncate).err().unwrap().to_string();
    assert!(asked.elapsed() >= busy::DEFAULT_BUSY_TIMEOUT, "it did not wait");
    assert!(error.starts_with("无法读写历史数据库，已停止启动，请检查磁盘和权限") && !error.contains("稍后再试"), "{error}");
    assert_eq!(fs::read(&path).unwrap(), before);
    // Any other failure of the disk is told at once.
    let mut attempts = 0;
    let error = open_with(&dir, move |_| {
        attempts += 1;
        assert_eq!(attempts, 1, "nothing to wait for");
        rusqlite::ffi::SQLITE_IOERR_READ
    });
    assert!(error.err().unwrap().to_string().contains(DISK));
}

/// A process killed while it wrote without the WAL (the change to WAL mode is such a write) leaves a
/// journal, which only a connection that may write can take back.
#[test]
fn a_journal_left_by_a_killed_process_is_taken_back() {
    let (dir, path) = older("start-journal", 11);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE; PRAGMA cache_size = 5; BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
         INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) SELECT 'x' || i, 's1', 'user', 'USER_TEXT', hex(randomblob(500)), 3 FROM n;",
    )
    .unwrap();
    let after = util::test_dir("start-journal-after");
    for name in ["history.db", "history.db-journal"] {
        fs::copy(dir.join(name), after.join(name)).unwrap();
    }
    drop(conn);
    assert!(existing_version(&after.join("history.db")).is_err(), "the journal has something to take back");
    let opened = open_database(&after).unwrap();
    assert_eq!((opened.previous_version, opened.applied), (Some(11), vec![12]));
    let messages: i64 = opened.conn.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)).unwrap();
    assert_eq!(messages, 1);
}

/// Two kernels that start on a new folder both find no session.
#[test]
fn two_kernels_make_one_default_session() {
    let (dir, _) = older("start-session", 0);
    let mut first = open_database(&dir).unwrap().conn;
    let second = open_database(&dir).unwrap().conn;
    let tx = first.transaction().unwrap();
    let made = crate::repo::ensure_default_session(&tx, "/w", "claude").unwrap();
    let found = std::thread::scope(|scope| {
        let finding = scope.spawn(move || crate::repo::ensure_default_session(&second, "/w", "claude").unwrap());
        // For its first look; without it the test only sees less.
        std::thread::sleep(Duration::from_millis(200));
        tx.commit().unwrap();
        finding.join().unwrap()
    });
    assert_eq!(found["id"], made["id"]);
    let sessions: i64 = first.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0)).unwrap();
    assert_eq!(sessions, 1);
}
