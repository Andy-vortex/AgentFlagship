//! `--mcp-stdio` from the outside: malformed frames, an overlong line and a call that is refused
//! must not stop the server; each request still gets its answer, and end of stdin ends the process.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A temp folder removed when the test ends, also when it fails.
struct TempRoot(std::path::PathBuf);

impl std::ops::Deref for TempRoot {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root() -> TempRoot {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("af-kernel-rs-mcp-it-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::create_dir_all(dir.join("project")).unwrap();
    TempRoot(dir)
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
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || BufReader::new(stdout).lines().map(|l| l.unwrap()).collect::<Vec<String>>());

    let mut send = |text: &[u8]| {
        stdin.write_all(text).unwrap();
        stdin.write_all(b"\n").unwrap();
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
        assert!(started.elapsed() < Duration::from_secs(60), "the server ends after stdin closes");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    let lines = reader.join().unwrap();
    let frames: Vec<Value> = lines.iter().map(|l| serde_json::from_str(l).expect("stdout carries only JSON frames")).collect();
    let by_id = |id: i64| frames.iter().find(|f| f["id"] == json!(id)).cloned();
    assert!(by_id(1).is_none() && by_id(2).is_none(), "invalid and overlong frames get no answer");
    assert_eq!(by_id(3).unwrap()["result"], json!({}));
    assert_eq!(by_id(4).unwrap()["result"], json!({"content": [{"type": "text", "text": "请提供有效会话"}], "isError": true}));
    let invalid = by_id(5).unwrap();
    assert_eq!(invalid["result"]["isError"], json!(true));
    assert!(
        invalid["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Required at session_id\nExpected string, received number at query")
    );
    assert_eq!(by_id(6).unwrap()["error"], json!({"code": -32601, "message": "Method not found"}));
    assert_eq!(frames.len(), 4);
}

/// A kernel in `--mcp-stdio` mode whose parent dies ends even while another process still holds
/// its stdin open (POSIX; on Windows the end of stdin is the only signal).
#[cfg(unix)]
#[test]
fn ends_when_its_parent_dies() {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Some(node) = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("node")).find(|n| n.is_file())) else {
        eprintln!("node not on PATH; skipped");
        return;
    };
    let root = temp_root();
    // The parent: node starts the kernel with node's own stdin (this test's pipe), prints its pid
    // and waits until it is killed.
    let script = "const c=require('child_process').spawn(process.argv[1],['--mcp-stdio'],{stdio:['inherit','ignore','ignore']});\
        process.stdout.write(c.pid+'\\n');setInterval(()=>{},1e6);";
    let mut parent = Command::new(node)
        .args(["-e", script, env!("CARGO_BIN_EXE_agentflagship-kernel")])
        .env_clear()
        .env("PATH", root.join("no-bin"))
        .env("HOME", root.join("home"))
        .env("AGENT_OFFICE_WORKSPACE", root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let held_stdin = parent.stdin.take().unwrap();
    let mut line = String::new();
    BufReader::new(parent.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let pid = Pid::from_raw(line.trim().parse().unwrap());
    // Let the kernel open its database and start watching.
    std::thread::sleep(Duration::from_millis(800));
    assert!(kill(pid, None).is_ok(), "the kernel runs while its parent lives");
    parent.kill().unwrap();
    parent.wait().unwrap();
    let gone = |pid: Pid| {
        kill(pid, None).is_err()
            || std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| s.rsplit(')').next().is_some_and(|r| r.trim_start().starts_with('Z')))
    };
    let started = Instant::now();
    while !gone(pid) && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let ended = gone(pid);
    if !ended {
        let _ = kill(pid, nix::sys::signal::Signal::SIGKILL);
    }
    drop(held_stdin);
    assert!(ended, "the kernel ends within 10 s after its parent died, stdin still open");
}

/// The parent dies while the kernel is still starting (here: the CLI scan waits 2 s on a slow
/// `claude --version`). The kernel must judge the parent against the one it started with, not
/// against whoever it was handed to by the time start-up finished.
#[cfg(unix)]
#[test]
fn ends_when_its_parent_dies_during_start_up() {
    use std::os::unix::fs::PermissionsExt;

    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Some(node) = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("node")).find(|n| n.is_file())) else {
        eprintln!("node not on PATH; skipped");
        return;
    };
    let root = temp_root();
    // A CLI the scan finds in ~/.local/bin and asks for its version: it answers after 2 s.
    let bin = root.join("home").join(".local").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let slow = bin.join("claude");
    std::fs::write(&slow, "#!/bin/sh\n/bin/sleep 2\necho 1.0.0\n").unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = "const c=require('child_process').spawn(process.argv[1],['--mcp-stdio'],{stdio:['inherit','ignore','ignore']});\
        process.stdout.write(c.pid+'\\n');setInterval(()=>{},1e6);";
    let mut parent = Command::new(node)
        .args(["-e", script, env!("CARGO_BIN_EXE_agentflagship-kernel")])
        .env_clear()
        .env("PATH", root.join("no-bin"))
        .env("HOME", root.join("home"))
        .env("AGENT_OFFICE_WORKSPACE", root.join("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let held_stdin = parent.stdin.take().unwrap();
    let mut line = String::new();
    BufReader::new(parent.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let pid = Pid::from_raw(line.trim().parse().unwrap());
    // Well inside the 2 s scan.
    std::thread::sleep(Duration::from_millis(300));
    parent.kill().unwrap();
    parent.wait().unwrap();
    let gone = |pid: Pid| {
        kill(pid, None).is_err()
            || std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| s.rsplit(')').next().is_some_and(|r| r.trim_start().starts_with('Z')))
    };
    let started = Instant::now();
    while !gone(pid) && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let ended = gone(pid);
    if !ended {
        let _ = kill(pid, nix::sys::signal::Signal::SIGKILL);
    }
    drop(held_stdin);
    assert!(ended, "the kernel ends within 10 s after its parent died during start-up, stdin still open");
}
