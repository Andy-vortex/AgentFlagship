//! Several finished kernels started on one data folder: at once and a little apart, on a new database,
//! the current one and older ones. Each starts, or says truthfully why not, and what they leave is what
//! one kernel alone leaves. `AF_DB_START_ROUNDS` repeats the matrix (1 without it).

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// Only against a hanging test; says nothing about how fast the kernel is.
const HANG_GUARD: Duration = Duration::from_secs(120);
/// How long the sentence `TAKEN` says a kernel waited.
const WAITED: Duration = Duration::from_secs(5);
const TAKEN: &str = "[AgentFlagship Kernel] 启动失败: 历史数据库正被另一个程序占用（通常是另一个 AgentFlagship 内核正在准备数据），等了 5 秒还没有轮到，已停止启动；本次启动没有改动数据，请稍后再试";
const ALREADY_RUNNING_CODE: i32 = 20;
const ALREADY_RUNNING_PREFIX: &str = "[AgentFlagship Kernel] 启动失败: 这个数据目录已经有一个 AgentFlagship 内核在运行";
const LATEST: i64 = 12;
const KERNEL: &str = env!("CARGO_BIN_EXE_agentflagship-kernel");
const GAP: &str = "AF_DB_START_GAP";
const ARGS: &str = "AF_DB_START_ARGS";

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TempRoot {
    fn new() -> TempRoot {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("af-kernel-rs-db-start-{}-{n:08}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for dir in ["home", "project", "tmp"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        TempRoot(root)
    }

    fn data(&self) -> PathBuf {
        self.0.join("home").join(".agenthub")
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", self.0.join("no-bin"))
            .env("HOME", self.0.join("home"))
            .env("USERPROFILE", self.0.join("home"))
            .env("AGENT_OFFICE_WORKSPACE", self.0.join("project"))
            .env("PORT", "0")
            .envs(["TMPDIR", "TEMP", "TMP"].map(|name| (name, self.0.join("tmp"))))
            .current_dir(&self.0);
        // Windows needs it for sockets.
        if let Some(windows) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", windows);
        }
        command
    }
}

/// Not a test of its own: with `GAP` in the environment it is the gate in front of one kernel. The gate is
/// up and waiting before any kernel starts; after its line it waits `GAP` ms and becomes the kernel.
#[test]
fn gate() {
    let Some(gap) = std::env::var(GAP).ok().and_then(|ms| ms.parse().ok()) else { return };
    println!("\ngate: ready");
    std::io::stdin().read_line(&mut String::new()).unwrap();
    std::thread::sleep(Duration::from_millis(gap));
    println!("\ngate: gone");
    let mut kernel = Command::new(KERNEL);
    kernel.args(std::env::var(ARGS).unwrap().lines()).env_remove(GAP).env_remove(ARGS);
    #[cfg(unix)]
    panic!("no kernel: {}", std::os::unix::process::CommandExt::exec(&mut kernel));
    #[cfg(not(unix))]
    std::process::exit(kernel.status().unwrap().code().unwrap_or(-1));
}

/// A kernel, or the gate in front of it.
struct Kernel {
    child: Child,
    input: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    errors: Option<std::thread::JoinHandle<String>>,
    let_go: Instant,
    ready_file: Option<PathBuf>,
}

/// Also when the test fails: a kernel ends with its input, and only then can its folder be removed.
impl Drop for Kernel {
    fn drop(&mut self) {
        drop(self.input.take());
        let start = Instant::now();
        while self.child.try_wait().is_ok_and(|status| status.is_none()) && start.elapsed() < HANG_GUARD {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, PartialEq)]
enum Fate {
    Started,
    /// It waited its time and said so.
    Taken,
    /// A second HTTP kernel refused at once because another HTTP kernel holds the data directory lock.
    AlreadyRunning,
}

impl Kernel {
    /// `http`: the kernel of the desktop, with the name of its ready file. Otherwise `--mcp-stdio`.
    fn at_gate(root: &TempRoot, gap: Duration, http: Option<&str>) -> Kernel {
        let ready_file = http.map(|name| root.0.join(name));
        let args = match &ready_file {
            Some(file) => format!("--exit-when-stdin-closes\n--ready-file={}", file.display()),
            None => "--mcp-stdio".into(),
        };
        let mut child = root
            .command(&std::env::current_exe().unwrap())
            .args(["--exact", "gate", "--nocapture"])
            .env(GAP, gap.as_millis().to_string())
            .env(ARGS, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (input, output, mut errors) = (child.stdin.take(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        let errors = Some(std::thread::spawn(move || {
            let mut text = String::new();
            let _ = errors.read_to_string(&mut text);
            text
        }));
        let kernel = Kernel { child, input, lines, errors, let_go: Instant::now(), ready_file };
        assert!(kernel.reads("gate: ready"));
        kernel
    }

    /// Whether the line comes; not when the output ends first.
    fn reads(&self, wanted: &str) -> bool {
        loop {
            match self.lines.recv_timeout(HANG_GUARD) {
                Ok(line) if line == wanted => return true,
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("no `{wanted}`"),
            }
        }
    }

    fn let_go(&mut self) {
        self.let_go = Instant::now();
        self.input.as_mut().unwrap().write_all(b"go\n").unwrap();
    }

    fn ended(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < HANG_GUARD, "the kernel does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the kernel answers, or has ended.
    fn answers(&mut self) -> bool {
        assert!(self.reads("gate: gone"));
        if let Some(file) = self.ready_file.clone() {
            let start = Instant::now();
            while !file.exists() {
                if self.child.try_wait().unwrap().is_some() {
                    return false;
                }
                assert!(start.elapsed() < HANG_GUARD, "the kernel is not ready");
                std::thread::sleep(Duration::from_millis(5));
            }
            return true;
        }
        // Fails when the kernel is gone already.
        let _ = self.input.as_mut().unwrap().write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        self.reads(r#"{"result":{},"jsonrpc":"2.0","id":1}"#)
    }

    /// What became of it: started, ended properly and wrote nothing on stderr; or the one other way.
    fn fate(mut self, answered: bool) -> Fate {
        drop(self.input.take());
        let (status, lived) = (self.ended(), self.let_go.elapsed());
        let errors = self.errors.take().unwrap().join().unwrap();
        if answered {
            assert_eq!((status.code(), errors.as_str()), (Some(0), ""), "a kernel that started ends well");
            return Fate::Started;
        }
        if self.ready_file.is_some() && status.code() == Some(ALREADY_RUNNING_CODE) {
            let line = errors.trim_end();
            assert!(
                line.starts_with(ALREADY_RUNNING_PREFIX) && line.ends_with("），这一个没有启动"),
                "unexpected already-running stderr: {line}"
            );
            return Fate::AlreadyRunning;
        }
        assert_eq!((status.code(), errors.trim_end()), (Some(1), TAKEN), "the only reason not to start");
        // Not about speed: the sentence says how long it waited.
        assert!(lived >= WAITED, "it did not wait as long as it says");
        Fate::Taken
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    New,
    Current,
    /// Version 11.
    OneBehind,
    /// Version 4, release 1.2.0: the oldest database there is a copy of.
    Oldest,
}

/// Makes the database the kernels find.
fn prepare(root: &TempRoot, from: From) {
    const ROWS: &str = "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('old', '旧版会话', '/w', 'claude', 1, 1);
         INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('old-message', 'old', 'user', 'USER_TEXT', '旧版历史消息', 2);";
    let file = root.data().join("history.db");
    match from {
        From::New => {}
        From::Oldest => {
            std::fs::create_dir(root.data()).unwrap();
            let db = Connection::open(file).unwrap();
            db.execute_batch(include_str!("../../../packages/desktop/test/history-v1.2.0.sql")).unwrap();
            db.execute_batch(ROWS).unwrap();
        }
        From::Current | From::OneBehind => {
            assert_eq!(together(root, &[Duration::ZERO], 0), [Fate::Started]);
            let db = Connection::open(file).unwrap();
            db.execute_batch(ROWS).unwrap();
            if from == From::OneBehind {
                db.execute_batch(
                    "DROP TABLE schedule_runs; DROP TABLE schedules; DROP INDEX messages_planning_open;
                     ALTER TABLE messages DROP COLUMN source_json; ALTER TABLE messages DROP COLUMN planning_open;
                     DELETE FROM schema_migrations WHERE version = 12; PRAGMA user_version = 11;",
                )
                .unwrap();
            }
        }
    }
}

/// Lets one kernel for each gap go at the same moment; the first `http` of them are the desktop's.
fn together(root: &TempRoot, gaps: &[Duration], http: usize) -> Vec<Fate> {
    let ready: Vec<String> = (0..http).map(|n| format!("ready-{n}")).collect();
    let mut kernels: Vec<Kernel> =
        gaps.iter().enumerate().map(|(n, gap)| Kernel::at_gate(root, *gap, ready.get(n).map(String::as_str))).collect();
    kernels.iter_mut().for_each(Kernel::let_go);
    // All stay until the last one is up.
    let answered: Vec<bool> = kernels.iter_mut().map(Kernel::answers).collect();
    let fates: Vec<Fate> = kernels.into_iter().zip(answered).map(|(kernel, answered)| kernel.fate(answered)).collect();
    assert!(fates.contains(&Fate::Started), "somebody has the database");
    fates
}

/// All that is left: every object, every row but for ids and the times of this start, and the backups.
fn left_in(root: &TempRoot) -> Vec<String> {
    let db = Connection::open(root.data().join("history.db")).unwrap();
    let read = |sql: &str| -> Vec<String> {
        let mut stmt = db.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let mut left = read("SELECT 'version ' || user_version FROM pragma_user_version");
    assert_eq!(left, [format!("version {LATEST}")]);
    left.extend(read("SELECT 'check ' || integrity_check FROM pragma_integrity_check"));
    // Which tables of the planner there are depends on what else runs.
    left.extend(read(
        "SELECT type || ' ' || name || ' ' || coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_stat%' ORDER BY type, name",
    ));
    for table in read("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_stat%' ORDER BY name") {
        let columns = read(&format!(
            "SELECT name FROM pragma_table_info('{table}') WHERE name NOT IN ('applied_at', 'economy_started_at', 'updated_at', 'created_at')"
        ));
        // The default session's id is made up; of the other tables every value counts.
        let row = columns.iter().map(|c| format!("CASE WHEN quote(\"{c}\") LIKE '''sess_%' THEN 'sess' ELSE quote(\"{c}\") END"));
        let row = row.collect::<Vec<_>>().join(" || ',' || ");
        left.extend(read(&format!("SELECT {row} FROM \"{table}\"")).into_iter().map(|row| format!("{table}: {row}")));
    }
    for entry in std::fs::read_dir(root.data()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.starts_with("history.db.") && name.contains(".tmp") {
            left.push(CUT_OFF.into());
        } else if name.starts_with("history.db.") {
            let version: i64 =
                Connection::open(root.data().join(&name)).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
            left.push(format!("file {name}, version {version}"));
        }
    }
    left.sort();
    // Paths of this folder.
    left.iter().map(|line| line.replace(&*root.0.to_string_lossy(), "<root>")).collect()
}

/// A backup that was not whole when its kernel was killed; it keeps its temporary name for ten minutes.
const CUT_OFF: &str = "cut-off backup";

fn alone(from: From, http: usize) -> Vec<String> {
    let root = TempRoot::new();
    prepare(&root, from);
    assert_eq!(together(&root, &[Duration::ZERO], http), [Fate::Started]);
    left_in(&root)
}

#[test]
fn kernels_on_one_folder_start_as_one_would() {
    let rounds: usize = std::env::var("AF_DB_START_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let kinds = [From::New, From::Current, From::OneBehind, From::Oldest];
    let whole = kinds.map(|from| alone(from, 0));
    let mut cases = Vec::new();
    for (from, whole) in kinds.iter().zip(&whole) {
        for count in [2, 3, 8] {
            for gap in [0, 5, 30, 200] {
                cases.push((*from, whole, count, gap));
            }
        }
    }
    let (next, taken) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while let Some((from, whole, count, gap)) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let gaps: Vec<Duration> = (0..*count).map(|n| Duration::from_millis(gap * n)).collect();
                    for round in 0..rounds {
                        let root = TempRoot::new();
                        prepare(&root, *from);
                        let fates = together(&root, &gaps, 0);
                        taken.fetch_add(fates.iter().filter(|fate| **fate == Fate::Taken).count(), Ordering::Relaxed);
                        assert_eq!(&left_in(&root), *whole, "{from:?}, {count} kernels {gap} ms apart, round {round}");
                    }
                    println!("{from:?}, {count} kernels {gap} ms apart: {rounds} rounds");
                }
            });
        }
    });
    println!("kernels that waited in vain: {}", taken.into_inner());
}

/// Two windows and two MCP clients: only one HTTP kernel acquires the data-directory lock
/// (the other exits immediately with code 20), while both MCP clients share the database;
/// one default session and one set of start-up rows are left.
#[test]
fn kernels_of_the_desktop_and_of_mcp_clients_start_on_one_new_folder() {
    let whole = alone(From::New, 1);
    assert_eq!(whole.iter().filter(|line| line.starts_with("sessions: ")).count(), 1, "one default session");
    for _ in 0..3 {
        let root = TempRoot::new();
        let fates = together(&root, &[Duration::ZERO; 4], 2);
        let http_fates = &fates[..2];
        let mcp_fates = &fates[2..];
        assert_eq!(http_fates.iter().filter(|f| **f == Fate::Started).count(), 1, "exactly one HTTP kernel starts: {http_fates:?}");
        assert_eq!(
            http_fates.iter().filter(|f| **f == Fate::AlreadyRunning).count(),
            1,
            "the second HTTP kernel must exit with AlreadyRunning: {http_fates:?}"
        );
        assert!(
            mcp_fates.iter().all(|f| *f != Fate::AlreadyRunning),
            "MCP helpers must never be blocked by the HTTP instance lock: {mcp_fates:?}"
        );
        assert_eq!(left_in(&root), whole);
    }
}

/// Killed at whatever it is doing; the next one makes the database whole.
#[test]
fn a_kernel_killed_while_it_starts_leaves_a_database_the_next_one_opens() {
    for from in [From::New, From::Oldest] {
        let whole = alone(from, 0);
        for after in (0..100).step_by(5) {
            let root = TempRoot::new();
            prepare(&root, from);
            let mut killed = root
                .command(Path::new(KERNEL))
                .arg("--mcp-stdio")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(Duration::from_millis(after));
            killed.kill().unwrap();
            killed.wait().unwrap();
            assert_eq!(together(&root, &[Duration::ZERO], 0), [Fate::Started]);
            let mut left = left_in(&root);
            left.retain(|line| line != CUT_OFF);
            assert_eq!(left, whole, "{from:?}, killed after {after} ms");
        }
    }
}

/// The client of `--mcp-stdio` sees stderr only.
#[test]
fn both_ways_to_start_say_on_stderr_why_not() {
    for args in [&["--mcp-stdio"][..], &["--exit-when-stdin-closes"]] {
        let root = TempRoot::new();
        std::fs::create_dir(root.data()).unwrap();
        std::fs::write(root.data().join("history.db"), vec![b'x'; 8192]).unwrap();
        let out = root.command(Path::new(KERNEL)).args(args).stdin(Stdio::piped()).output().unwrap();
        let errors = String::from_utf8(out.stderr).unwrap();
        assert_eq!((out.status.code(), out.stdout.len(), errors.lines().count()), (Some(1), 0, 1), "{errors}");
        assert!(errors.starts_with("[AgentFlagship Kernel] 启动失败: 历史数据库已损坏，或者不是数据库文件"), "{errors}");
    }
}
