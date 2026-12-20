//! Integration tests for the fatal-exit contract (`docs/kernel-contract/process.md`, Shutdown).
//!
//! Compiled and run only when the test-only `fault-injection` Cargo feature is enabled. Each test
//! launches the real `agentflagship-kernel` binary in its own temporary data directory (cleaned up
//! on drop) and verifies:
//! 1. A panic ends the process with exit code 1.
//! 2. The session token is redacted from `logs/kernel.log` and never leaks to stdout/stderr.
//! 3. Closing after a fatal error is bounded by the 5 s deadline even if shutdown hangs.
//! 4. A second panic while closing exits immediately with code 1 without waiting for the deadline.

#![cfg(feature = "fault-injection")]
#![forbid(unsafe_code)]

use std::io::Read;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A temp folder removed when the test ends, including on panic.
struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root(name: &str) -> TempRoot {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("af-fatal-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempRoot(dir)
}

struct FatalOutcome {
    status_code: Option<i32>,
    port: u16,
    token: String,
    close_elapsed: Duration,
    stdout: String,
    stderr: String,
    log: String,
}

fn run_fault_case(name: &str, mode: &str) -> FatalOutcome {
    let root = temp_root(name);
    let home = root.0.join("home");
    let workspace = root.0.join("workspace");
    let tmp = root.0.join("tmp");
    let ready_dir = root.0.join("ready");
    let empty_bin = root.0.join("empty-bin");
    for dir in [&home, &workspace, &tmp, &ready_dir, &empty_bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let ready_file = ready_dir.join("ready.json");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agentflagship-kernel"));
    cmd.arg("--ready-file").arg(&ready_file).env_clear();
    for key in ["SYSTEMROOT", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC", "LANG", "LC_ALL"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        // Empty PATH avoids spawning ~120 `where` probes during `cli::scan` on Windows;
        // fatal-exit tests do not invoke any external CLI.
        .env("PATH", &empty_bin)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PORT", "0")
        .env("AGENT_OFFICE_WORKSPACE", &workspace)
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        .env("AF_TEST_FAULT_INJECT", mode)
        .current_dir(&root.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn agentflagship-kernel");

    let start = Instant::now();
    let ready: Value = loop {
        if let Ok(text) = std::fs::read_to_string(&ready_file)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            break value;
        }
        if let Ok(Some(status)) = child.try_wait() {
            if let Ok(text) = std::fs::read_to_string(&ready_file)
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                break value;
            }
            let mut stderr = String::new();
            if let Some(mut s) = child.stderr.take() {
                let _ = s.read_to_string(&mut stderr);
            }
            panic!("kernel exited ({status}) before writing ready file; stderr:\n{stderr}");
        }
        if start.elapsed() >= Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("kernel did not write ready file within 60 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let ready_at = Instant::now();

    assert_eq!(ready["type"], "kernel-ready");
    let port = ready["port"].as_u64().expect("ready port") as u16;
    let token = ready["token"].as_str().expect("ready token").to_string();

    let status = loop {
        if let Some(status) = child.try_wait().expect("poll kernel exit") {
            break status;
        }
        if ready_at.elapsed() >= Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("kernel did not exit within 20 s after injected fault `{mode}`");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let close_elapsed = ready_at.elapsed();

    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let log = std::fs::read_to_string(home.join(".agenthub").join("logs").join("kernel.log")).expect("read kernel.log");

    FatalOutcome { status_code: status.code(), port, token, close_elapsed, stdout, stderr, log }
}

#[test]
fn panic_exits_with_code_1_and_redacts_token_from_log_and_stderr() {
    let out = run_fault_case("panic", "panic");
    assert_eq!(out.status_code, Some(1), "stderr:\n{}", out.stderr);
    assert_eq!(out.token.len(), 43, "unexpected token length");
    assert!(out.close_elapsed < Duration::from_secs(5), "normal fatal close took {:?}", out.close_elapsed);

    assert!(out.log.contains("内核内部错误，正在退出"), "log missing fatal line:\n{}", out.log);
    assert!(out.log.contains("injected fatal panic (panic)"), "log missing panic payload:\n{}", out.log);
    assert!(out.log.contains("[已隐藏]"), "log should contain redaction marker:\n{}", out.log);
    assert!(!out.log.contains(&out.token), "session token leaked into kernel.log");

    assert!(out.stderr.contains("内核内部错误，正在退出"), "stderr missing fatal notice:\n{}", out.stderr);
    assert!(!out.stderr.contains(&out.token), "session token leaked into stderr");
    assert!(!out.stdout.contains(&out.token), "session token leaked into stdout");

    assert!(TcpStream::connect(("127.0.0.1", out.port)).is_err(), "HTTP listener should be closed after fatal exit");
}

#[test]
fn hung_close_is_bounded_by_5s_deadline() {
    let out = run_fault_case("hang", "hang-on-close");
    assert_eq!(out.status_code, Some(1), "stderr:\n{}", out.stderr);
    assert!(out.log.contains("内核正在退出"), "log should show shutdown started:\n{}", out.log);
    assert!(!out.log.contains(&out.token), "session token leaked into kernel.log");
    assert!(!out.stderr.contains(&out.token), "session token leaked into stderr");
    assert!(
        out.close_elapsed >= Duration::from_secs(4),
        "expected 5 s fatal-close deadline to fire, exited too early in {:?}",
        out.close_elapsed
    );
    assert!(out.close_elapsed < Duration::from_secs(12), "fatal-close deadline did not bound hung shutdown: {:?}", out.close_elapsed);
}

#[test]
fn second_panic_during_close_exits_immediately() {
    let out = run_fault_case("double", "double-panic");
    assert_eq!(out.status_code, Some(1), "stderr:\n{}", out.stderr);
    assert!(
        out.close_elapsed < Duration::from_secs(4),
        "second panic during close should exit immediately without waiting 5 s, took {:?}",
        out.close_elapsed
    );
    assert!(out.log.contains("injected fatal panic (double-panic)"), "log missing first panic:\n{}", out.log);
    assert!(out.log.contains("injected second fatal panic during close"), "log missing second panic:\n{}", out.log);
    assert!(!out.log.contains(&out.token), "session token leaked into kernel.log");
    assert!(!out.stderr.contains(&out.token), "session token leaked into stderr");
}
