//! One full supervised cycle against the conformance suite's scripted CLI
//! (packages/kernel-conformance/stubs/scripted-cli.mjs): a message is planned by the supervisor,
//! the kernel is restarted on the same data folder while the plan waits for approval, the plan
//! is approved, the worker writes in its own work tree, the supervisor reviews the candidate, the
//! result is merged into the workspace and the session completes.
//!
//! The scripted CLI is a Node script, so this test needs `node` and `git` on PATH.

use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A temp folder removed when the test ends, also when it fails.
struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The real path as the kernel's own `realpath` gives it: on Windows without the `\\?\` prefix
/// of `canonicalize`, which git cannot use and the desktop app never passes.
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
    panic!("the full-cycle test needs `{name}` on PATH");
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(find_on_path("git")).args(args).current_dir(cwd).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A stub command `name` in `bin` that runs `script` with Node. On Windows it is an npm shim of
/// the standard form, as a real global npm install writes it, running a one-line script named
/// after the CLI: the kernel starts such a shim as `node <script>` (not through cmd.exe, which
/// cannot take a multi-line prompt), and the stub sees its own name in argv[1] as on POSIX.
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
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    path: std::ffi::OsString,
}

fn prepare(root: &Path) -> Folders {
    let (home, workspace, bin) = (root.join("home"), root.join("project"), root.join("bin"));
    for dir in [&home, &workspace, &bin, &root.join("tmp"), &root.join("ready")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let node = find_on_path("node");
    let git_exe = find_on_path("git");
    let stub = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs");
    let stub = real(&stub).expect("the conformance suite's scripted CLI");
    for name in ["claude", "codex"] {
        write_stub(&bin, name, &node, &stub);
    }
    let mut dirs = vec![bin.clone()];
    dirs.push(node.parent().unwrap().to_path_buf());
    dirs.push(git_exe.parent().unwrap().to_path_buf());
    // Basic tools the kernel runs (`which`; on Windows `where`). No AI CLI lives in these.
    if cfg!(windows) {
        let system_root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        dirs.push(system_root.join("System32"));
    } else {
        dirs.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    }
    let plan = json!({
        "plan": {
            "markdown": "## 方案\n\n实现 core。",
            "tasks": [{
                "id": "core", "role": "implement", "agentId": "codex", "title": "写入 src/core.ts",
                "executionSpec": "在工作区根目录创建 src/core.ts，导出 core 常量。",
                "targetFiles": ["src/core.ts"], "writeScope": ["src/core.ts"], "dependsOn": [],
                "acceptanceCriteria": ["src/core.ts 导出 core 常量"]
            }]
        },
        "review": { "verdict": "PASS" },
        "workers": [{ "match": "[执行单] core ", "write": { "src/core.ts": "export const core = 1;\n" }, "lines": ["已写入 src/core.ts"] }]
    });
    std::fs::write(root.join("script.json"), plan.to_string()).unwrap();
    std::fs::write(workspace.join("README.md"), "# fixture\n").unwrap();
    let package = json!({ "name": "flow-fixture", "private": true, "scripts": { "test": "node -e \"process.exit(0)\"" } });
    std::fs::write(workspace.join("package.json"), format!("{package:#}\n")).unwrap();
    git(&workspace, &["init", "-q", "-b", "main"]);
    git(&workspace, &["config", "user.name", "Fixture"]);
    git(&workspace, &["config", "user.email", "fixture@example.invalid"]);
    git(&workspace, &["config", "commit.gpgsign", "false"]);
    git(&workspace, &["add", "."]);
    git(&workspace, &["commit", "-q", "-m", "fixture"]);
    Folders { root: root.to_path_buf(), home, workspace, path: std::env::join_paths(dirs).unwrap() }
}

struct Kernel {
    child: Child,
    stdin: Option<ChildStdin>,
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Kernel {
    fn start(folders: &Folders, n: u32) -> Kernel {
        let ready = folders.root.join("ready").join(format!("ready-{n}.json"));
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
            assert!(child.try_wait().unwrap().is_none(), "the kernel exited before it was ready");
            assert!(started.elapsed() < Duration::from_secs(60), "the kernel is ready within 60 s");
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
        let mut request = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.header("Content-Type", "application/json").body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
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

    /// Ends the kernel the way the desktop app does: its stdin closes and it shuts down.
    fn stop(mut self) {
        drop(self.stdin.take());
        let started = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(30) {
                let _ = self.child.kill();
                panic!("the kernel did not stop within 30 s of its stdin closing");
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

async fn pending_card(kernel: &Kernel, detail_path: &str) -> Value {
    until("the plan card", Duration::from_secs(90), async || {
        let detail = kernel.get(detail_path).await;
        detail["session"]["messages"]
            .as_array()?
            .iter()
            .find(|m| m["type"] == "PLAN_APPROVAL_CARD" && m["planPayload"]["status"] == "PENDING")
            .cloned()
    })
    .await
}

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

const GOAL: &str = "请在 src/feature.ts 与 docs/notes.md 中实现完整的功能模块并补充文档，拆分任务后交给成员实现，验证通过后合入。";

#[tokio::test(flavor = "multi_thread")]
async fn message_to_merged_result_with_a_restart_in_between() {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = TempRoot(std::env::temp_dir().join(format!("af-kernel-rs-cycle-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&root.0).unwrap();
    let root_path = real(&root.0).unwrap();
    let folders = prepare(&root_path);
    let workspace = real(&folders.workspace).unwrap();
    let ws = workspace.to_string_lossy().to_string();

    let first = Kernel::start(&folders, 1);
    let boot = first.get("/api/bootstrap").await;
    let session_id = boot["activeSession"]["session"]["id"].as_str().unwrap().to_string();
    let policy =
        json!({ "enabled": false, "approvedVerificationChecksByWorkspace": { &ws: ["test"] }, "cliReviewByWorkspace": { &ws: true } });
    let (status, body) = first.call(reqwest::Method::PUT, "/api/routing-policy", Some(policy)).await;
    assert_eq!(status, 200, "{body}");
    let detail_path = format!("/api/sessions/{session_id}");
    let messages_path = format!("/api/sessions/{session_id}/messages");
    let approve_path = format!("/api/sessions/{session_id}/plan/approve");

    // 0. Setup, as a user does it once per project: the first run stops before the project's
    // `test` script, which nobody has approved yet; the user approves it.
    let (status, body) = first.call(reqwest::Method::POST, &messages_path, Some(json!({ "content": GOAL }))).await;
    assert_eq!(status, 201, "{body}");
    let card = pending_card(&first, &detail_path).await;
    let plan_id = card["planPayload"]["planId"].as_str().unwrap();
    let shown = first.shown(&session_id, plan_id).await;
    let approve = json!({ "planId": plan_id, "messageId": card["id"], "shown": shown });
    let (status, body) = first.call(reqwest::Method::POST, &approve_path, Some(approve)).await;
    assert_eq!(status, 200, "{body}\nplan card: {card}");
    let commands_path = format!("/api/workspace-commands?workspacePath={}", urlencode(&ws));
    let request = until("the check approval request", Duration::from_secs(120), async || {
        let list = first.get(&commands_path).await;
        list["requests"].as_array()?.iter().find(|r| r["status"] == "pending").cloned()
    })
    .await;
    let decision = json!({ "decision": "approve", "contentHash": request["contentHash"] });
    let path = format!("/api/workspace-commands/{}/decision", request["id"].as_str().unwrap());
    let (status, body) = first.call(reqwest::Method::POST, &path, Some(decision)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(git(&workspace, &["rev-list", "--count", "main"]), "1", "the setup run merged nothing");
    let plans_before = stub_calls(&root_path).iter().filter(|c| c["event"] == "plan").count();

    // 1. The message is planned and the plan waits for approval.
    let (status, sent) = first.call(reqwest::Method::POST, &messages_path, Some(json!({ "content": GOAL }))).await;
    assert_eq!(status, 201, "{sent}");
    let card = pending_card(&first, &detail_path).await;
    assert_eq!(card["planPayload"]["originMessageId"], sent["message"]["id"]);
    let session = first.get(&detail_path).await;
    assert_eq!(session["session"]["session"]["planStatus"], "AWAITING_PLAN_APPROVAL");
    first.stop();

    // 2. After a restart on the same data folder the same plan still waits.
    let second = Kernel::start(&folders, 2);
    let boot = second.get("/api/bootstrap").await;
    assert_eq!(boot["activeSession"]["session"]["id"], session_id.as_str());
    let detail = second.get(&detail_path).await;
    let pending: Vec<&Value> =
        detail["session"]["messages"].as_array().unwrap().iter().filter(|m| m["planPayload"]["status"] == "PENDING").collect();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["id"], card["id"]);

    // 3. Approval dispatches the task; the worker writes in its own work tree.
    let plan_id = card["planPayload"]["planId"].as_str().unwrap();
    let shown = second.shown(&session_id, plan_id).await;
    let approve = json!({ "planId": plan_id, "messageId": card["id"], "shown": shown });
    let (status, body) = second.call(reqwest::Method::POST, &approve_path, Some(approve)).await;
    assert_eq!(status, 200, "{body}");

    // 4. Review and merge; the session completes.
    let started = Instant::now();
    let done = loop {
        let detail = second.get(&detail_path).await;
        if detail["session"]["session"]["planStatus"] == "COMPLETED" {
            break detail;
        }
        if started.elapsed() > Duration::from_secs(180) {
            let messages: Vec<String> = detail["session"]["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| format!("{} {}", m["type"], m["content"].as_str().unwrap_or_default().chars().take(300).collect::<String>()))
                .collect();
            let log = std::fs::read_to_string(folders.home.join(".agenthub").join("logs").join("kernel.log")).unwrap_or_default();
            let log: Vec<&str> = log.lines().rev().take(40).collect();
            panic!(
                "the session did not complete: {}\nthreads: {}\nmessages:\n{}\nkernel log (newest first):\n{}",
                detail["session"]["session"],
                detail["session"]["threads"],
                messages.join("\n"),
                log.join("\n")
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(done["session"]["session"]["progress"], 100);
    let threads = done["session"]["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2, "one thread per run");
    assert!(threads.iter().all(|t| t["status"] == "DONE" && t["agentId"] == "codex"));
    let calls = stub_calls(&root_path);
    let worker = calls.iter().rfind(|c| c["event"] == "worker").expect("the worker ran");
    let worker_cwd = PathBuf::from(worker["cwd"].as_str().unwrap());
    assert_ne!(real(&worker_cwd).unwrap_or(worker_cwd.clone()), workspace, "the worker ran in its own work tree");
    assert_eq!(calls.iter().filter(|c| c["event"] == "plan").count(), plans_before + 1, "planned once, before the restart");
    assert!(calls.iter().any(|c| c["event"] == "review"), "the supervisor reviewed the candidate");
    let merged =
        until("the merged file", Duration::from_secs(60), async || std::fs::read_to_string(workspace.join("src").join("core.ts")).ok())
            .await;
    // The work tree follows the user's own line-ending settings (Git for Windows checks out CRLF by
    // default); the merged commit itself must hold the worker's text exactly, LF included.
    assert_eq!(merged.replace("\r\n", "\n"), "export const core = 1;\n");
    assert_eq!(git(&workspace, &["show", "main:src/core.ts"]), "export const core = 1;");
    assert!(git(&workspace, &["ls-files", "--eol", "src/core.ts"]).starts_with("i/lf "), "the merged blob keeps LF line endings");
    assert_eq!(git(&workspace, &["rev-list", "--count", "main"]), "2", "one merge commit on top of the fixture");
    let view = until("the merged delivery receipt", Duration::from_secs(60), async || {
        let (_, view) = second
            .http
            .get(format!("{}/api/sessions/{session_id}/recoveries", second.base))
            .bearer_auth(&second.token)
            .header("X-Delivery-View", "1")
            .send()
            .await
            .ok()?
            .json_value()
            .await;
        view["deliveries"].as_array()?.iter().find(|d| d["reason"] == "MERGED").cloned()
    })
    .await;
    assert_eq!(view["integration"], "merged");
    assert_eq!(view["review"], "passed");
    second.stop();
}

/// `response.json()` without reqwest's `json` feature.
trait JsonValue {
    async fn json_value(self) -> (u16, Value);
}

impl JsonValue for reqwest::Response {
    async fn json_value(self) -> (u16, Value) {
        let status = self.status().as_u16();
        let text = self.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}
