//! `--mcp-stdio` from the outside: malformed frames, an overlong line and a call that is refused
//! must not stop the server; each request still gets its answer, and end of stdin ends the process.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn temp_root() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("af-kernel-rs-mcp-it-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::create_dir_all(dir.join("project")).unwrap();
    dir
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
    std::fs::remove_dir_all(&root).unwrap();
}
