//! `--mcp-stdio` from the outside: malformed frames, an overlong line and a call that is refused
//! must not stop the server; each request still gets its answer, and end of stdin ends the process.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

mod support;
use support::{TempRoot, new_root, temp_name};

/// For a kernel to start, answer and end. Only against a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

/// A temp folder with an empty `home` and `project`.
fn temp_root() -> TempRoot {
    let root = support::temp_root("af-kernel-rs-mcp-it-");
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::create_dir(root.join("project")).unwrap();
    root
}

/// Where the kernel of a test writes its stderr, for [`scene`].
fn stderr_file(root: &Path) -> Stdio {
    std::fs::File::create(root.join("stderr.txt")).unwrap().into()
}

fn read(file: PathBuf) -> String {
    std::fs::read(&file).map_or_else(|e| format!("<{e}>"), |bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn kernel_log(root: &Path) -> String {
    read(root.join("home").join(".agenthub").join("logs").join("kernel.log"))
}

/// What a failed test says about its kernel; the folder is gone once the test has ended.
fn scene(root: &Path, ended: &str) -> String {
    format!(
        "the kernel: {ended}\nits folder: {}\nits stderr: {}\nits log: {}",
        root.display(),
        read(root.join("stderr.txt")),
        kernel_log(root)
    )
}

/// All tests of this file run at once in one process, and a clock can say the same time twice.
#[test]
fn temp_names_differ_also_within_one_tick_of_the_clock() {
    let now = SystemTime::now();
    let threads: Vec<_> =
        (0..8).map(|_| std::thread::spawn(move || (0..12_500).map(|_| temp_name("x-", now)).collect::<Vec<_>>())).collect();
    let names: std::collections::HashSet<String> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    assert_eq!(names.len(), 100_000);
}

#[test]
fn a_temp_folder_that_is_there_already_is_refused() {
    let root = temp_root();
    let (taken, kept) = (root.join("taken"), root.join("taken").join("kept"));
    std::fs::create_dir(&taken).unwrap();
    std::fs::write(&kept, "").unwrap();
    assert!(std::panic::catch_unwind(|| new_root(taken)).is_err(), "two tests would share the folder");
    assert!(kept.exists());
}

#[test]
fn bad_input_is_dropped_and_requests_still_answer() {
    let root = temp_root();
    let mut child = Command::new(env!("CARGO_BIN_EXE_agentflagship-kernel"))
        .arg("--mcp-stdio")
        .env_clear()
        .env("PATH", root.join("no-bin"))
        .env("HOME", root.join("home"))
        .env("USERPROFILE", root.join("home"))
        .env("AGENT_OFFICE_WORKSPACE", root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr_file(&root))
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || BufReader::new(stdout).lines().map(|l| l.unwrap()).collect::<Vec<String>>());

    let mut send = |text: &[u8]| {
        if let Err(e) = stdin.write_all(text).and_then(|()| stdin.write_all(b"\n")) {
            let _ = child.kill();
            panic!("the kernel reads no more: {e}\n{}", scene(&root, &format!("{:?}", child.wait())));
        }
    };
    send(b"not json");
    send(b"[1,2]");
    send(&[0xff, 0xfe, 0x00, 0x7b]);
    send(br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":"x"}"#);
    // Longer than the 10 MiB line bound: dropped up to its newline.
    let long = format!(r#"{{"jsonrpc":"2.0","id":2,"method":"ping","params":{{"pad":"{}"}}}}"#, "a".repeat(11 * 1024 * 1024));
    send(long.as_bytes());
    send(br#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#);
    send(
        br#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"find_symbol","arguments":{"session_id":"none","query":"x"}}}"#,
    );
    send(br#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"find_symbol","arguments":{"query":7}}}"#);
    send(br#"{"jsonrpc":"2.0","id":6,"method":"no/such"}"#);
    drop(stdin);

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < LIMIT, "the server ends after stdin closes\n{}", scene(&root, "still runs"));
        std::thread::sleep(Duration::from_millis(50));
    };
    let seen = scene(&root, &status.to_string());
    assert!(status.success(), "{seen}");
    let lines = reader.join().unwrap();
    let frames: Vec<Value> = lines
        .iter()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("stdout carries only JSON frames, not {l:?}: {e}\n{seen}")))
        .collect();
    let by_id = |id: i64| frames.iter().find(|f| f["id"] == json!(id)).cloned();
    assert!(by_id(1).is_none() && by_id(2).is_none(), "invalid and overlong frames get no answer");
    let answer = |id: i64| by_id(id).unwrap_or_else(|| panic!("no answer to {id}\n{seen}"));
    assert_eq!(answer(3)["result"], json!({}));
    assert_eq!(answer(4)["result"], json!({"content": [{"type": "text", "text": "请提供有效会话"}], "isError": true}));
    let invalid = answer(5);
    assert_eq!(invalid["result"]["isError"], json!(true));
    assert!(
        invalid["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Required at session_id\nExpected string, received number at query")
    );
    assert_eq!(answer(6)["error"], json!({"code": -32601, "message": "Method not found"}));
    assert_eq!(frames.len(), 4, "{seen}");
}

/// The parent of a kernel in `--mcp-stdio` mode: node starts it with its own stdin, stdout and
/// stderr, prints its pid, says so when it ends, and waits until it is killed itself. The kernel's
/// answers come on the same stdout.
const PARENT: &str = "const c=require('child_process').spawn(process.argv[1],['--mcp-stdio'],{stdio:'inherit',windowsHide:true});\
    c.on('exit',(code,signal)=>process.stdout.write('ended: exit code '+code+', signal '+signal+'\\n'));\
    process.stdout.write(c.pid+'\\n');setInterval(()=>{},1e6);";

/// Such a parent with its kernel; the test holds the other end of their stdin.
struct Family {
    parent: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    pid: u32,
    /// What the parent said of the kernel's end.
    ended: Option<String>,
    // The last field: the folder goes after the processes that use it.
    root: TempRoot,
}

impl Family {
    /// `None` without node.
    fn start(root: TempRoot) -> Option<Family> {
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        let Some(node) = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|n| n.is_file()))
        else {
            eprintln!("node not on PATH; skipped");
            return None;
        };
        let mut command = Command::new(node);
        command
            .args(["-e", PARENT, env!("CARGO_BIN_EXE_agentflagship-kernel")])
            .env_clear()
            .env("PATH", root.join("no-bin"))
            .env("HOME", root.join("home"))
            .env("USERPROFILE", root.join("home"))
            .env("AGENT_OFFICE_WORKSPACE", root.join("project"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr_file(&root));
        #[cfg(windows)]
        {
            // Without this node does not start; and no console window.
            command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        }
        let mut parent = command.spawn().unwrap();
        let stdin = parent.stdin.take();
        let stdout = parent.stdout.take().unwrap();
        let (sender, lines) = channel();
        std::thread::spawn(move || BufReader::new(stdout).lines().map_while(Result::ok).try_for_each(|line| sender.send(line)));
        let mut family = Family { parent, stdin, lines, pid: 0, ended: None, root };
        let first = family.lines.recv_timeout(LIMIT);
        family.pid =
            first.as_ref().ok().and_then(|line| line.parse().ok()).unwrap_or_else(|| panic!("no kernel: {first:?}\n{}", family.scene()));
        Some(family)
    }

    fn scene(&self) -> String {
        scene(&self.root, self.ended.as_deref().unwrap_or("nobody has seen it end"))
    }

    /// The next line within `limit`; `Err` when the kernel has ended.
    fn line(&mut self, limit: Duration) -> Result<Option<String>, String> {
        if self.ended.is_none() {
            match self.lines.recv_timeout(limit) {
                Ok(line) if !line.starts_with("ended: ") => return Ok(Some(line)),
                Ok(line) => self.ended = Some(line),
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => self.ended = Some("it and its parent have ended".into()),
            }
        }
        Err(self.scene())
    }

    /// The kernel answers, so it has started and watches its parent.
    fn answers(&mut self) -> Result<(), String> {
        // A failed write shows below: then no answer comes.
        let _ = self.stdin.as_mut().unwrap().write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
        let line = self.line(LIMIT)?.ok_or_else(|| format!("no answer\n{}", self.scene()))?;
        let frame: Value = serde_json::from_str(&line).unwrap_or_default();
        if frame == json!({"jsonrpc": "2.0", "id": 1, "result": {}}) {
            Ok(())
        } else {
            Err(format!("not an answer: {line}\n{}", self.scene()))
        }
    }

    /// The kernel runs now and for the time given.
    fn runs_for(&mut self, time: Duration) -> Result<(), String> {
        match self.line(time)? {
            Some(line) => Err(format!("it was asked nothing: {line}\n{}", self.scene())),
            None if self.gone() => Err(format!("no such process\n{}", self.scene())),
            None => Ok(()),
        }
    }

    /// `file` comes to be there, and the kernel still runs then.
    fn runs_until(&mut self, file: &Path) -> Result<(), String> {
        let started = Instant::now();
        while !file.exists() {
            self.runs_for(Duration::from_millis(20))?;
            if started.elapsed() > LIMIT {
                return Err(format!("{} never came\n{}", file.display(), self.scene()));
            }
        }
        self.runs_for(Duration::ZERO)
    }

    #[cfg(unix)]
    fn gone(&self) -> bool {
        let pid = self.pid;
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid.cast_signed()), None).is_err()
            || std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| s.rsplit(')').next().is_some_and(|r| r.trim_start().starts_with('Z')))
    }

    /// Here only the parent tells.
    #[cfg(windows)]
    fn gone(&self) -> bool {
        false
    }

    /// Kills the parent. The kernel must end within 10 s, for that reason, with stdin still open.
    #[cfg(unix)]
    fn kernel_follows_its_parent(&mut self) {
        self.parent.kill().unwrap();
        self.parent.wait().unwrap();
        let started = Instant::now();
        while !self.gone() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let ended = self.gone();
        if !ended {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(self.pid.cast_signed()), nix::sys::signal::Signal::SIGKILL);
        }
        assert!(ended, "the kernel ends within 10 s after its parent died, stdin still open\n{}", self.scene());
        // Not one that ended for a reason of its own just before.
        assert!(kernel_log(&self.root).contains("父进程已退出"), "the kernel ended because its parent died\n{}", self.scene());
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        // The end of stdin ends a kernel that still runs; its folder can go only after that.
        drop(self.stdin.take());
        while let Ok(Some(_)) = self.line(Duration::from_secs(10)) {}
        let _ = self.parent.kill();
        let _ = self.parent.wait();
    }
}

/// The `ends_*` tests wait until a kernel is gone. One that never came up is gone as well:
/// that must not count, and the failure must say what became of it.
#[test]
fn a_kernel_that_ended_by_itself_is_told_from_one_that_runs() {
    let root = temp_root();
    // No folder can be made in there.
    std::fs::remove_dir(root.join("home")).unwrap();
    std::fs::write(root.join("home"), "").unwrap();
    let Some(mut family) = Family::start(root) else { return };
    let file = family.root.join("project");
    for why in [family.answers(), family.runs_for(Duration::ZERO), family.runs_until(&file)] {
        let why = why.expect_err("the kernel has ended");
        assert!(why.contains("exit code 1"), "{why}");
        assert!(why.contains("its stderr: [AgentFlagship Kernel] 无法创建数据目录"), "{why}");
    }
}

#[test]
fn a_kernel_that_runs_is_seen_to_run() {
    let Some(mut family) = Family::start(temp_root()) else { return };
    family.answers().unwrap();
    let file = family.root.join("project");
    family.runs_until(&file).unwrap();
}

/// A kernel in `--mcp-stdio` mode whose parent dies ends even while another process still holds
/// its stdin open (POSIX; on Windows the end of stdin is the only signal).
#[cfg(unix)]
#[test]
fn ends_when_its_parent_dies() {
    let Some(mut family) = Family::start(temp_root()) else { return };
    if let Err(why) = family.answers() {
        panic!("the kernel starts: {why}");
    }
    // It looks at its parent every 500 ms.
    if let Err(why) = family.runs_for(Duration::from_millis(800)) {
        panic!("the kernel runs while its parent lives: {why}");
    }
    family.kernel_follows_its_parent();
}

/// The parent dies while the kernel is still starting (here: the CLI scan waits 2 s on a slow
/// `claude --version`). The kernel must judge the parent against the one it started with, not
/// against whoever it was handed to by the time start-up finished.
#[cfg(unix)]
#[test]
fn ends_when_its_parent_dies_during_start_up() {
    use std::os::unix::fs::PermissionsExt;

    let root = temp_root();
    // A CLI the scan finds in ~/.local/bin and asks for its version: it answers after 2 s.
    let bin = root.join("home").join(".local").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let (slow, asked) = (bin.join("claude"), root.join("asked"));
    std::fs::write(&slow, format!("#!/bin/sh\n: > '{}'\n/bin/sleep 2\necho 1.0.0\n", asked.display())).unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let Some(mut family) = Family::start(root) else { return };
    // Then the 2 s of the scan have just begun.
    if let Err(why) = family.runs_until(&asked) {
        panic!("the kernel is starting when its parent dies: {why}");
    }
    family.kernel_follows_its_parent();
}
