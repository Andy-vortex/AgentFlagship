//! Rust equivalents of bench cases D1 (`原目录有草稿`) and D2 (`依赖未准备`), corresponding to
//! `交接单 · 两阶段 draft` and `交接单 · 两阶段 prepare` in `packages/kernel/test/managed-run.test.ts`.
//!
//! Each test spawns the real `agentflagship-kernel` binary in an isolated temporary root (isolated
//! `HOME`, `USERPROFILE`, `LOCALAPPDATA`, `TMPDIR`, `PATH`, `PORT=0`) so offline npm cache setup
//! and SQLite state never touch the host user's directories or collide across parallel runs.

use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};

const PLAN_ID: &str = "plan_handoff";
const RUN_ID: &str = "run_plan_handoff";
const PACKAGE: &str = "af-fixture-only";
const TARBALL: &str = "af-fixture-only-1.0.0.tgz";

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn real(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    let text = real.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    Ok(real)
}

fn find_on_path(name: &str) -> PathBuf {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("handoff_bench needs `{name}` on PATH");
}

fn find_npm_cli(node: &Path) -> PathBuf {
    let dir = node.parent().unwrap();
    for candidate in [
        dir.join("node_modules").join("npm").join("bin").join("npm-cli.js"),
        dir.join("..").join("lib").join("node_modules").join("npm").join("bin").join("npm-cli.js"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("handoff_bench needs npm-cli.js next to node ({})", node.display());
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(find_on_path("git")).args(args).current_dir(cwd).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_stub(bin: &Path, name: &str, node: &Path, script: &Path) {
    if cfg!(windows) {
        let dir = bin.join("node_modules").join("af-stubs");
        std::fs::create_dir_all(&dir).unwrap();
        let import = format!(
            "import {{ pathToFileURL }} from 'node:url';\nawait import(pathToFileURL({}).href);\n",
            json!(script.to_string_lossy())
        );
        std::fs::write(dir.join(format!("{name}.mjs")), import).unwrap();
        let shim = [
            "@ECHO off",
            "GOTO start",
            ":find_dp0",
            "SET dp0=%~dp0",
            "EXIT /b",
            ":start",
            "SETLOCAL",
            "CALL :find_dp0",
            "",
            "IF EXIST \"%dp0%\\node.exe\" (",
            "  SET \"_prog=%dp0%\\node.exe\"",
            ") ELSE (",
            "  SET \"_prog=node\"",
            "  SET PATHEXT=%PATHEXT:;.JS;=;%",
            ")",
            "",
            &format!(
                "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\af-stubs\\{name}.mjs\" %*"
            ),
            "",
        ]
        .join("\r\n");
        std::fs::write(bin.join(format!("{name}.cmd")), shim).unwrap();
    } else {
        let file = bin.join(name);
        std::fs::write(&file, format!("#!{}\nimport({});\n", node.display(), json!(script.to_string_lossy()))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

struct Folders {
    _guard: TempRoot,
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    path: std::ffi::OsString,
}

fn make_folders(tag: &str) -> Folders {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let raw = std::env::temp_dir().join(format!("af-handoff-{tag}-{}-{n}-{nanos}", std::process::id()));
    std::fs::create_dir(&raw).expect("a temp folder of its own");
    let guard = TempRoot(raw.clone());
    let root = real(&raw).unwrap();
    let (home, workspace, bin) = (root.join("home"), root.join("project"), root.join("bin"));
    for dir in [&home, &workspace, &bin, &root.join("tmp"), &root.join("ready")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let node = find_on_path("node");
    let git_exe = find_on_path("git");
    let stub = real(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs"))
        .expect("scripted-cli.mjs");
    for name in ["claude", "codex"] {
        write_stub(&bin, name, &node, &stub);
    }
    let mut dirs = vec![bin, node.parent().unwrap().to_path_buf(), git_exe.parent().unwrap().to_path_buf()];
    if cfg!(windows) {
        let system_root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        dirs.push(system_root.join("System32"));
    } else {
        dirs.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    }
    let script = json!({
        "review": { "verdict": "PASS" },
        "workers": [{
            "match": "[执行单] api ",
            "write": { "api.txt": "ok\n" },
            "lines": ["已完成实际实现，产物在 api.txt。"]
        }]
    });
    std::fs::write(root.join("script.json"), script.to_string()).unwrap();
    Folders { _guard: guard, root, home, workspace, path: std::env::join_paths(dirs).unwrap() }
}

fn init_git(workspace: &Path) {
    git(workspace, &["init", "-q", "-b", "main"]);
    git(workspace, &["config", "core.autocrlf", "false"]);
    git(workspace, &["config", "core.eol", "lf"]);
    git(workspace, &["config", "user.name", "Fixture"]);
    git(workspace, &["config", "user.email", "fixture@example.test"]);
    git(workspace, &["config", "commit.gpgsign", "false"]);
    git(workspace, &["add", "."]);
    git(workspace, &["commit", "-q", "-m", "fixture"]);
}

struct Kernel {
    child: Child,
    stdin: Option<ChildStdin>,
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Kernel {
    fn start(folders: &Folders) -> Kernel {
        let ready = folders.root.join("ready").join("ready.json");
        let tmp = folders.root.join("tmp");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agentflagship-kernel"));
        cmd.arg("--ready-file").arg(&ready).arg("--exit-when-stdin-closes").env_clear();
        for key in ["SYSTEMROOT", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC", "LANG", "LC_ALL"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let mut child = cmd
            .env("PATH", &folders.path)
            .env("HOME", &folders.home)
            .env("USERPROFILE", &folders.home)
            .env("LOCALAPPDATA", &folders.home)
            .env("PORT", "0")
            .env("AGENT_OFFICE_WORKSPACE", &folders.workspace)
            .env("AF_STUB_LOG", folders.root.join("stub-calls.log"))
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .current_dir(&folders.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let info: Value = loop {
            if let Ok(text) = std::fs::read_to_string(&ready)
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                break value;
            }
            assert!(child.try_wait().unwrap().is_none(), "kernel exited before ready");
            assert!(started.elapsed() < Duration::from_secs(60), "kernel ready within 60 s");
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(info["type"], "kernel-ready");
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(30)).build().unwrap();
        Kernel {
            stdin: child.stdin.take(),
            child,
            base: format!("http://127.0.0.1:{}", info["port"]),
            token: info["token"].as_str().unwrap().to_string(),
            http,
        }
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token);
        if let Some(body) = body {
            req = req.header("Content-Type", "application/json").body(body.to_string());
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    /// What the card shows now, as its approval brings it back.
    async fn shown(&self, session_id: &str, plan_id: &str) -> Value {
        self.get(&format!("/api/sessions/{session_id}/plan/{plan_id}/card")).await["digest"].clone()
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.call(reqwest::Method::GET, path, None).await;
        assert_eq!(status, 200, "GET {path}: {body}");
        body
    }

    async fn deliveries(&self, session_id: &str) -> Vec<Value> {
        let resp = self
            .http
            .get(format!("{}/api/sessions/{session_id}/recoveries", self.base))
            .bearer_auth(&self.token)
            .header("X-Delivery-View", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
        body["deliveries"].as_array().cloned().unwrap_or_default()
    }

    fn stop(mut self) {
        drop(self.stdin.take());
        let started = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(30) {
                let _ = self.child.kill();
                panic!("kernel did not stop within 30 s");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

async fn until<T>(label: &str, timeout: Duration, mut read: impl AsyncFnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = read().await {
            return value;
        }
        assert!(started.elapsed() < timeout, "timed out waiting for {label}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn stub_calls(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join("stub-calls.log")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn open_db(home: &Path) -> Connection {
    let conn = Connection::open(home.join(".agenthub").join("history.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn
}

fn read_run(home: &Path, run_id: &str) -> Value {
    let conn = open_db(home);
    let raw: String = conn
        .query_row("SELECT value_json FROM app_settings WHERE key = ?1", [format!("orchestration_run:{run_id}")], |r| r.get(0))
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn task_spec(id: &str, write_scope: &[&str], depends_on: &[&str]) -> Value {
    json!({
        "id": id,
        "agentId": "codex",
        "title": id,
        "executionSpec": "Create requested files",
        "targetFiles": write_scope,
        "writeScope": write_scope,
        "role": "implement",
        "acceptanceCriteria": [format!("Finish {id}")],
        "dependsOn": depends_on,
    })
}

/// Grants the workspace `test` script (`node check.cjs`) and inserts a pending two-stage plan card
/// (`planMarkdown: "保密样本需求"`, stage 1 `api`, remaining stage `docs`), matching the TS
/// `proposeExecutionPlan` setup in `managed-run.test.ts`.
fn seed_consent_and_two_stage_plan(home: &Path, session_id: &str, ws: &str) -> String {
    let conn = open_db(home);
    let canonical = json!(["agentoffice-workspace-commands/v1", ws, "package.json", [["test", "node check.cjs"]]]).to_string();
    let hash = hex_lower(&Sha256::digest(canonical.as_bytes()));
    let commands_json = json!([{ "name": "test", "command": "node check.cjs" }]).to_string();
    conn.execute(
        "INSERT OR REPLACE INTO workspace_command_approvals
           (id, workspace_key, source, origin, commands_json, content_hash, status, created_at, decided_at)
         VALUES (?1, ?2, 'package.json', 'package.json 里的 scripts', ?3, ?4, 'approved', 1, 1)",
        params![format!("wca_{PLAN_ID}"), ws, commands_json, hash],
    )
    .unwrap();

    let msg_id = format!("msg_{PLAN_ID}");
    let plan_payload = json!({
        "planId": PLAN_ID,
        "status": "PENDING",
        "revisionCount": 0,
        "planMarkdown": "保密样本需求",
        "originalGoal": "保密样本需求",
        "proposedTasks": [task_spec("api", &["api.txt"], &[])],
        "graphVersion": 1,
        "attachmentIds": [],
        "remainingStages": [[task_spec("docs", &["docs.txt"], &["api"])]],
        "planningInfo": {
            "source": "cli",
            "stage": 1,
            "stageCount": 2,
            "elapsedMs": 1,
            "repair": false,
            "attempts": []
        }
    });
    conn.execute(
        "INSERT INTO messages
           (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
         VALUES (?1, ?2, 'claude', '主控', 'PLAN_APPROVAL_CARD', '保密样本需求', '[]', ?3, 10)",
        params![&msg_id, session_id, plan_payload.to_string()],
    )
    .unwrap();
    msg_id
}

async fn wait_feedback(kernel: &Kernel, home: &Path, session_id: &str, count: usize) -> Value {
    let path = format!("/api/sessions/{session_id}");
    until("EXECUTION_FEEDBACK and settled run", Duration::from_secs(120), async || {
        let detail = kernel.get(&path).await;
        let feedbacks: Vec<Value> =
            detail["session"]["messages"].as_array()?.iter().filter(|m| m["type"] == "EXECUTION_FEEDBACK").cloned().collect();
        (feedbacks.len() >= count && read_run(home, RUN_ID)["settled"] == true).then_some(detail)
    })
    .await
}

fn next_stage_cards(detail: &Value) -> Vec<Value> {
    detail["session"]["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["planPayload"]["previousPlanId"] == PLAN_ID)
        .cloned()
        .collect()
}

fn live_delivery_of(deliveries: &[Value], run_id: &str) -> Value {
    deliveries.iter().find(|d| d["runId"] == run_id).cloned().expect("delivery receipt present")
}

/// D1 (`原目录有草稿`): equivalent to `交接单 · 两阶段 draft` in `packages/kernel/test/managed-run.test.ts`.
#[tokio::test(flavor = "multi_thread")]
async fn handoff_two_stage_draft() {
    let folders = make_folders("d1");
    std::fs::write(folders.workspace.join("package.json"), json!({"name": "fixture", "scripts": {"test": "node check.cjs"}}).to_string())
        .unwrap();
    std::fs::write(folders.workspace.join("check.cjs"), "if (!require('fs').existsSync('api.txt')) process.exit(3);\n").unwrap();
    init_git(&folders.workspace);
    let base = git(&folders.workspace, &["rev-parse", "HEAD"]);
    let draft = folders.workspace.join("draft.txt");
    std::fs::write(&draft, "未保存\n").unwrap();

    let ws = folders.workspace.to_string_lossy().to_string();
    let kernel = Kernel::start(&folders);
    let boot = kernel.get("/api/bootstrap").await;
    let session_id = boot["activeSession"]["session"]["id"].as_str().unwrap().to_string();

    let set_policy = |checks: Vec<&str>| {
        json!({
            "enabled": false,
            "approvedVerificationChecksByWorkspace": { &ws: checks },
            "cliReviewByWorkspace": { &ws: true }
        })
    };
    let (status, body) = kernel.call(reqwest::Method::PUT, "/api/routing-policy", Some(set_policy(vec!["test"]))).await;
    assert_eq!(status, 200, "{body}");

    let msg_id = seed_consent_and_two_stage_plan(&folders.home, &session_id, &ws);
    let approve_path = format!("/api/sessions/{session_id}/plan/approve");
    let approve = json!({ "planId": PLAN_ID, "messageId": msg_id, "shown": kernel.shown(&session_id, PLAN_ID).await });
    let (status, body) = kernel.call(reqwest::Method::POST, &approve_path, Some(approve)).await;
    assert_eq!(status, 200, "{body}");

    let detail = wait_feedback(&kernel, &folders.home, &session_id, 1).await;
    let run = read_run(&folders.home, RUN_ID);
    let sha = run["candidateSha"].as_str().unwrap().to_string();
    assert_ne!(sha, base);
    assert_eq!(git(&folders.workspace, &["rev-parse", "HEAD"]), base);
    assert_eq!(next_stage_cards(&detail).len(), 0);
    assert_eq!(detail["session"]["threads"][0]["status"], "DONE");

    let calls = stub_calls(&folders.root);
    assert_eq!(calls.iter().filter(|c| c["event"] == "worker").count(), 1);
    assert_eq!(calls.iter().filter(|c| c["event"] == "review").count(), 1);

    let receipt = live_delivery_of(&kernel.deliveries(&session_id).await, RUN_ID);
    assert_eq!(receipt["reason"], "AWAITING_MERGE", "a draft alone is not drift: {receipt}");
    assert_eq!(receipt["execution"], "returned");
    let receipt_text = receipt.to_string();
    assert!(!receipt_text.contains(&ws) && !receipt_text.contains("保密样本需求"), "receipt leaked path or goal: {receipt_text}");
    let revision = receipt["revision"].clone();

    // Advancing target HEAD triggers TARGET_CHANGED without overwriting REVIEWED evidence.
    git(&folders.workspace, &["commit", "--allow-empty", "-qm", "target moved"]);
    let drift = live_delivery_of(&kernel.deliveries(&session_id).await, RUN_ID);
    assert_eq!(drift["reason"], "TARGET_CHANGED", "{drift}");
    assert_eq!(drift["integration"], "none");
    assert_eq!(drift["review"], "blocked");
    assert_eq!(drift["canCheck"], false);
    assert!(drift["quality"].is_null());
    assert!(drift["verified"].as_array().is_some_and(Vec::is_empty));
    assert_eq!(drift["attention"], true);
    assert_eq!(read_run(&folders.home, RUN_ID)["phase"], "REVIEWED", "do not overwrite previous evidence");
    git(&folders.workspace, &["reset", "--soft", &base]);

    let check_path = format!("/api/sessions/{session_id}/deliveries/{RUN_ID}/check");
    let check_body = json!({ "revision": revision, "candidate": sha });

    // Refused while workspace draft exists; draft stays byte-for-byte intact.
    let (status, body) = kernel.call(reqwest::Method::POST, &check_path, Some(check_body.clone())).await;
    assert_eq!(status, 409, "{body}");
    assert!(body["error"].as_str().unwrap_or_default().contains("草稿"), "{body}");
    assert_eq!(std::fs::read(&draft).unwrap(), "未保存\n".as_bytes());

    // Refused after removing draft while HEAD is still at baseline.
    std::fs::remove_file(&draft).unwrap();
    let (status, body) = kernel.call(reqwest::Method::POST, &check_path, Some(check_body.clone())).await;
    assert_eq!(status, 409, "{body}");
    assert!(body["error"].as_str().unwrap_or_default().contains("基线"), "{body}");

    // Manual fast-forward keeps AWAITING_MERGE until explicitly checked.
    git(&folders.workspace, &["merge", "--ff-only", &sha]);
    let after_ff = live_delivery_of(&kernel.deliveries(&session_id).await, RUN_ID);
    assert_eq!(after_ff["reason"], "AWAITING_MERGE", "allow exact manual fast-forward check: {after_ff}");
    let history = git(&folders.workspace, &["reflog", "show", "--format=%H", "main"]);

    // Revoking check approval refuses check_delivery.
    let (status, body) = kernel.call(reqwest::Method::PUT, "/api/routing-policy", Some(set_policy(vec![]))).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = kernel.call(reqwest::Method::POST, &check_path, Some(check_body.clone())).await;
    assert_eq!(status, 409, "{body}");
    assert!(body["error"].as_str().unwrap_or_default().contains("撤销"), "{body}");

    // Restoring check approval allows concurrent check_delivery with idempotency.
    let (status, body) = kernel.call(reqwest::Method::PUT, "/api/routing-policy", Some(set_policy(vec!["test"]))).await;
    assert_eq!(status, 200, "{body}");
    let ((s1, b1), (s2, b2)) = tokio::join!(
        kernel.call(reqwest::Method::POST, &check_path, Some(check_body.clone())),
        kernel.call(reqwest::Method::POST, &check_path, Some(check_body.clone())),
    );
    assert_eq!((s1, s2), (200, 200), "{b1} / {b2}");
    let mut dups = vec![b1["duplicate"].as_bool().unwrap(), b2["duplicate"].as_bool().unwrap()];
    dups.sort();
    assert_eq!(dups, vec![false, true]);
    let (s3, b3) = kernel.call(reqwest::Method::POST, &check_path, Some(check_body)).await;
    assert_eq!(s3, 200, "{b3}");
    assert_eq!(b3["duplicate"], true);

    let final_detail = kernel.get(&format!("/api/sessions/{session_id}")).await;
    let cards = next_stage_cards(&final_detail);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["planPayload"]["status"], "PENDING");
    assert_eq!(cards[0]["planPayload"]["previousStageSha"], sha);
    assert_eq!(read_run(&folders.home, RUN_ID)["phase"], "PUBLISHED");
    assert_eq!(git(&folders.workspace, &["reflog", "show", "--format=%H", "main"]), history);

    let calls = stub_calls(&folders.root);
    assert_eq!(calls.iter().filter(|c| c["event"] == "worker").count(), 1);
    assert_eq!(calls.iter().filter(|c| c["event"] == "review").count(), 1);
    kernel.stop();
}

/// D2 (`依赖未准备`): equivalent to `交接单 · 两阶段 prepare` in `packages/kernel/test/managed-run.test.ts`.
#[tokio::test(flavor = "multi_thread")]
async fn handoff_two_stage_prepare() {
    let folders = make_folders("d2");
    let node = find_on_path("node");
    let npm_cli = find_npm_cli(&node);

    // Build and cache a local fixture package in the isolated home's npm cache.
    let pack = folders.root.join("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("package.json"), json!({"name": PACKAGE, "version": "1.0.0"}).to_string()).unwrap();
    std::fs::write(pack.join("index.js"), "module.exports = true;\n").unwrap();

    let run_npm = |cache: &Path, args: &[&str]| {
        let mut cmd = Command::new(&node);
        cmd.arg(&npm_cli).args(args).current_dir(&pack).env_clear();
        for key in ["SYSTEMROOT", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let out = cmd
            .env("PATH", &folders.path)
            .env("HOME", &folders.home)
            .env("USERPROFILE", &folders.home)
            .env("LOCALAPPDATA", &folders.home)
            .env("npm_config_cache", cache)
            .env("npm_config_offline", "true")
            .env("npm_config_ignore_scripts", "true")
            .env("npm_config_update_notifier", "false")
            .env("npm_config_audit", "false")
            .env("npm_config_fund", "false")
            .output()
            .unwrap();
        assert!(out.status.success(), "npm {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };

    let primary_cache = if cfg!(windows) { folders.home.join("npm-cache") } else { folders.home.join(".npm") };
    run_npm(&primary_cache, &["pack", "--silent"]);
    run_npm(&primary_cache, &["cache", "add", &format!("./{TARBALL}")]);
    let tarball_bytes = std::fs::read(pack.join(TARBALL)).unwrap();
    let integrity = format!("sha512-{}", base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&tarball_bytes)));

    std::fs::write(
        folders.workspace.join("package.json"),
        json!({
            "name": "example",
            "scripts": { "test": "node check.cjs" },
            "devDependencies": { PACKAGE: "1.0.0" }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(folders.workspace.join("check.cjs"), format!("require('{PACKAGE}');\n")).unwrap();
    std::fs::write(
        folders.workspace.join("package-lock.json"),
        json!({
            "name": "example",
            "lockfileVersion": 3,
            "requires": true,
            "packages": {
                "": { "name": "example", "devDependencies": { PACKAGE: "1.0.0" } },
                format!("node_modules/{PACKAGE}"): {
                    "version": "1.0.0",
                    "integrity": integrity,
                    "resolved": format!("https://registry.npmjs.org/{PACKAGE}/-/{TARBALL}"),
                    "dev": true
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    init_git(&folders.workspace);
    let base = git(&folders.workspace, &["rev-parse", "HEAD"]);

    let ws = folders.workspace.to_string_lossy().to_string();
    let kernel = Kernel::start(&folders);
    let boot = kernel.get("/api/bootstrap").await;
    let session_id = boot["activeSession"]["session"]["id"].as_str().unwrap().to_string();
    let policy = json!({
        "enabled": false,
        "approvedVerificationChecksByWorkspace": { &ws: ["test"] },
        "cliReviewByWorkspace": { &ws: true }
    });
    let (status, body) = kernel.call(reqwest::Method::PUT, "/api/routing-policy", Some(policy)).await;
    assert_eq!(status, 200, "{body}");

    let msg_id = seed_consent_and_two_stage_plan(&folders.home, &session_id, &ws);
    let approve_path = format!("/api/sessions/{session_id}/plan/approve");
    let approve = json!({ "planId": PLAN_ID, "messageId": msg_id, "shown": kernel.shown(&session_id, PLAN_ID).await });
    let (status, body) = kernel.call(reqwest::Method::POST, &approve_path, Some(approve)).await;
    assert_eq!(status, 200, "{body}");

    let detail = wait_feedback(&kernel, &folders.home, &session_id, 1).await;
    let run = read_run(&folders.home, RUN_ID);
    let sha = run["candidateSha"].as_str().unwrap().to_string();
    assert_ne!(sha, base);
    assert_eq!(git(&folders.workspace, &["rev-parse", "HEAD"]), base);
    assert_eq!(next_stage_cards(&detail).len(), 0);
    assert_eq!(detail["session"]["threads"][0]["status"], "DONE");

    let receipt = live_delivery_of(&kernel.deliveries(&session_id).await, RUN_ID);
    assert_eq!(receipt["reason"], "MISSING_DEPENDENCY", "{receipt}");
    assert_eq!(receipt["execution"], "returned");
    let receipt_text = receipt.to_string();
    assert!(!receipt_text.contains(&ws) && !receipt_text.contains("保密样本需求"), "receipt leaked path or goal: {receipt_text}");

    let calls = stub_calls(&folders.root);
    assert_eq!(calls.iter().filter(|c| c["event"] == "worker").count(), 1);
    assert_eq!(calls.iter().filter(|c| c["event"] == "review").count(), 0);

    // Recovery preview offers `prepare`; stale expectedSha is refused; matching candidateSha runs offline prepare + review.
    let recoveries = kernel.get(&format!("/api/sessions/{session_id}/recoveries")).await;
    let preview = recoveries.as_array().unwrap().iter().find(|p| p["runId"] == RUN_ID).cloned().expect("recovery preview present");
    assert!(preview["actions"].as_array().unwrap().iter().any(|a| a == "prepare"), "{preview}");

    let confirm_path = format!("/api/sessions/{session_id}/recoveries/{RUN_ID}");
    let request = json!({
        "action": "prepare",
        "revision": preview["revision"],
        "expectedSha": sha,
        "idempotencyKey": "offline-test"
    });
    let mut stale = request.clone();
    stale["expectedSha"] = json!(base);
    let (status, body) = kernel.call(reqwest::Method::POST, &confirm_path, Some(stale)).await;
    assert_eq!(status, 409, "stale expectedSha must be refused: {body}");

    let (status, body) = kernel.call(reqwest::Method::POST, &confirm_path, Some(request.clone())).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "ok": true, "duplicate": false }));

    let _ = wait_feedback(&kernel, &folders.home, &session_id, 2).await;
    let after = read_run(&folders.home, RUN_ID);
    assert_eq!(after["phase"], "REVIEWED", "summary={:?} preflight={:?}", after["summary"], after["preflight"]);
    assert_eq!(after["review"]["sha"], sha);
    assert_eq!(after["preflight"]["results"], json!([{ "name": "test", "exitCode": 0, "status": "passed" }]));
    assert_eq!(git(&folders.workspace, &["rev-parse", "HEAD"]), base);
    assert!(!folders.workspace.join("node_modules").exists(), "workspace must not keep node_modules");
    let candidate_path = PathBuf::from(after["candidatePath"].as_str().unwrap());
    assert!(!candidate_path.join("node_modules").exists(), "candidate must not keep node_modules");

    let calls = stub_calls(&folders.root);
    assert_eq!(calls.iter().filter(|c| c["event"] == "worker").count(), 1, "worker must not re-run");
    assert_eq!(calls.iter().filter(|c| c["event"] == "review").count(), 1, "reviewer ran once");

    let (status, body) = kernel.call(reqwest::Method::POST, &confirm_path, Some(request)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["duplicate"], true);

    let after_receipt = live_delivery_of(&kernel.deliveries(&session_id).await, RUN_ID);
    let roles: Vec<&str> = after_receipt["usage"]["rows"].as_array().unwrap().iter().filter_map(|r| r["role"].as_str()).collect();
    assert_eq!(roles, vec!["worker", "review"]);
    kernel.stop();
}
