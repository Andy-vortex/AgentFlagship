//! Recovery matrix tests (ST2 / design doc §4.3 N4).
//!
//! Covers the interruption points (Points 1–5), 7 invalid evidence variants,
//! manual fast-forward check, AF09 checkpoints (with optional stress repeats via
//! `AF_AF09_REPEATS`), resumed-run workspace command consent gate, and legacy snapshot refusal.
//!
//! Lives inside the crate (`#[cfg(test)]`) because `agentflagship-kernel` is a binary-only crate
//! (`[[bin]]`, no `[lib]`). Running directly against `AppState` avoids spawning the full binary's
//! PATH CLI scan on every restart while still exercising real SQLite, real Git worktrees, real
//! `RunIntegration`, real `runs::recover` / `recovery_ops::reconcile` / `recovery::previews` /
//! `recovery_ops::confirm` / `recovery_ops::check_delivery`, and real `scripted-cli.mjs` workers
//! and reviewer.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::access::Access;
use crate::consent::{self, Command as ConsentCommand, CommandSet};
use crate::db::{self, Db};
use crate::orchestrator::git_run::{self, RunIntegration};
use crate::orchestrator::{Orchestrator, recovery, recovery_ops, runs, store, worker_tap};
use crate::pty::PtyManager;
use crate::secret::SecretBox;
use crate::server::{AppState, Hub, Shared};
use crate::util::seed::Seed;
use crate::worktree::Worktrees;
use crate::{code_index, install, org, quota, relays, repo, skills};

const PLAN_ID: &str = "plan_matrix";
pub(super) const RUN_ID: &str = "run_plan_matrix";
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) static SEQ: AtomicU64 = AtomicU64::new(1);
static TEST_SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();

async fn acquire_slot() -> OwnedSemaphorePermit {
    let sem = TEST_SLOTS.get_or_init(|| Arc::new(Semaphore::new(4))).clone();
    sem.acquire_owned().await.unwrap()
}

pub(super) struct TempRoot(pub(super) PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn find_on_path(name: &str) -> PathBuf {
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
    panic!("recovery_matrix_tests needs `{name}` on PATH");
}

fn git_raw(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new(find_on_path("git")).args(args).current_dir(cwd).output().unwrap();
    assert!(out.status.success(), "git {args:?} in {}: {out:?}", cwd.display());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(super) fn git(cwd: &Path, args: &[&str]) -> String {
    git_raw(cwd, args).trim().to_string()
}

/// Writes a per-test stub executable that logs what it was started with (`argv`) and bakes `AF_STUB_LOG` and `AF_SCRIPT` into its own JS
/// entry point before importing `scripted-cli.mjs`, so parallel tests never touch process-global
/// environment variables.
pub(super) fn write_stub(bin: &Path, name: &str, node: &Path, script: &Path, stub_log: &Path, script_json: &Path) -> PathBuf {
    std::fs::create_dir_all(bin).unwrap();
    let preamble = format!(
        "import {{ appendFileSync }} from 'node:fs';\nprocess.env.AF_STUB_LOG = {};\nprocess.env.AF_SCRIPT = {};\n\
         appendFileSync(process.env.AF_STUB_LOG, JSON.stringify({{ event: 'argv', member: {}, role: process.env.AGENT_OFFICE_ROLE ?? '', args: process.argv.slice(2) }}) + '\\n');\n",
        json!(stub_log.to_string_lossy()),
        json!(script_json.to_string_lossy()),
        json!(name)
    );
    if cfg!(windows) {
        let dir = bin.join("node_modules").join("af-stubs");
        std::fs::create_dir_all(&dir).unwrap();
        let entry = format!(
            "{preamble}import {{ pathToFileURL }} from 'node:url';\nawait import(pathToFileURL({}).href);\n",
            json!(script.to_string_lossy())
        );
        std::fs::write(dir.join(format!("{name}.mjs")), entry).unwrap();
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
        let cmd_path = bin.join(format!("{name}.cmd"));
        std::fs::write(&cmd_path, shim).unwrap();
        cmd_path
    } else {
        let file = bin.join(name);
        let body = format!("#!{}\n{preamble}await import({});\n", node.display(), json!(script.to_string_lossy()));
        std::fs::write(&file, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }
}

fn task_spec(id: &str, depends_on: &[&str]) -> Value {
    json!({
        "id": id,
        "title": id,
        "agentId": "codex",
        "executionSpec": format!("交付 {id}.txt"),
        "targetFiles": [format!("{id}.txt")],
        "writeScope": [format!("{id}.txt")],
        "role": "implement",
        "acceptanceCriteria": [format!("核对 {id}.txt 内容")],
        "dependsOn": depends_on,
    })
}

pub(super) fn recovery_request(preview: &Value, action: &str) -> Value {
    let mut request = json!({
        "action": action,
        "revision": preview["revision"],
        "expectedSha": preview["expectedSha"],
        "idempotencyKey": format!("matrix-{action}"),
    });
    if action == "resume" && preview["shown"].is_string() {
        request["shown"] = preview["shown"].clone();
    }
    request
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    ApprovedNotDispatched,
    WorkerExitUnknown,
    StagedFirstItem,
    Reviewing,
    PublishedUnsettled,
}

impl Point {
    fn label(self) -> &'static str {
        match self {
            Point::ApprovedNotDispatched => "审批后未派发",
            Point::WorkerExitUnknown => "旧执行器退出未知",
            Point::StagedFirstItem => "候选已集成首项",
            Point::Reviewing => "验收中",
            Point::PublishedUnsettled => "快进后未记账",
        }
    }
}

pub(super) struct Fixture {
    _permit: OwnedSemaphorePermit,
    _guard: TempRoot,
    pub(super) root: PathBuf,
    home: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) workspace: PathBuf,
    claude_bin: PathBuf,
    codex_bin: PathBuf,
    pub(super) session_id: String,
    pub(super) baseline: String,
    tasks: Vec<Value>,
    state: Option<Shared>,
}

impl Fixture {
    pub(super) async fn setup(point: Point, approve_commands: bool) -> Fixture {
        let docs = if point == Point::StagedFirstItem { vec![task_spec("docs", &["api"])] } else { vec![] };
        Fixture::setup_with(point, approve_commands, docs).await
    }

    /// `rest`: the tasks after `api`.
    pub(super) async fn setup_with(point: Point, approve_commands: bool, rest: Vec<Value>) -> Fixture {
        let permit = acquire_slot().await;
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let raw_root = std::env::temp_dir().join(format!("af-rmatrix-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir(&raw_root).expect("a temp folder of its own");
        let guard = TempRoot(raw_root.clone());
        let root = git_run::realpath(&raw_root).unwrap();
        let home = root.join("home");
        let data_dir = home.join(".agenthub");
        let workspace = root.join("workspace");
        let bin = root.join("bin");
        for dir in [&home, &data_dir, &bin] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let node = find_on_path("node");
        let stub =
            git_run::realpath(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs"))
                .unwrap();
        let stub_log = root.join("stub-calls.log");
        let script_json = root.join("script.json");

        let tasks = [vec![task_spec("api", &[])], rest].concat();

        let script = json!({
            "review": { "verdict": "PASS" },
            "workers": [
                {
                    "match": "[执行单] api ",
                    "write": { "api.txt": "api verified\n" },
                    "lines": ["已按指定范围完成文件写入并提供验证记录。"]
                },
                {
                    "match": "[执行单] docs ",
                    "write": { "docs.txt": "docs verified\n" },
                    "lines": ["已按指定范围完成文件写入并提供验证记录。"]
                }
            ]
        });
        std::fs::write(&script_json, script.to_string()).unwrap();

        let claude_bin = write_stub(&bin, "claude", &node, &stub, &stub_log, &script_json);
        let codex_bin = write_stub(&bin, "codex", &node, &stub, &stub_log, &script_json);

        // The files the check looks at, and so what is in the repository: a task that writes nothing has none.
        let checked: Vec<&str> = tasks.iter().filter(|t| t["writeScope"] != json!([])).map(|t| t["id"].as_str().unwrap()).collect();
        static OF_API: Seed<String> = Seed::new();
        static OF_BOTH: Seed<String> = Seed::new();
        let make = async |workspace: &Path| {
            std::fs::write(workspace.join("package.json"), json!({"name": "matrix", "scripts": {"test": "node check.cjs"}}).to_string())
                .unwrap();
            let check_js: String = checked
                .iter()
                .map(|id| {
                    format!(
                        "require('node:assert/strict').equal(require('node:fs').readFileSync('{id}.txt','utf8').replace(/\\r\\n/g, '\\n'), '{id} verified\\n');"
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            std::fs::write(workspace.join("check.cjs"), check_js).unwrap();

            git(workspace, &["init", "-q", "-b", "main"]);
            git(workspace, &["config", "core.autocrlf", "false"]);
            git(workspace, &["config", "core.eol", "lf"]);
            git(workspace, &["config", "user.name", "Tester"]);
            git(workspace, &["config", "user.email", "test@example.test"]);
            git(workspace, &["config", "commit.gpgsign", "false"]);
            git(workspace, &["add", "."]);
            git(workspace, &["commit", "-qm", "baseline"]);
            git(workspace, &["rev-parse", "HEAD"])
        };
        let seed = match checked[..] {
            ["api"] => &OF_API,
            ["api", "docs"] => &OF_BOTH,
            _ => panic!("{checked:?} needs a seed of its own"),
        };
        let baseline = seed.copy_to(&workspace, make).await;
        let repository = git_run::realpath(Path::new(&git(&workspace, &["rev-parse", "--path-format=absolute", "--git-common-dir"])))
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let ws_str = workspace.to_string_lossy().to_string();

        // Open database directly via kernel's own migrations.
        let opened = db::open_database(&data_dir).unwrap();
        let db_handle = Db::start(opened.conn);
        let session = {
            let ws = ws_str.clone();
            db_handle.call(move |conn| repo::ensure_default_session(conn, &ws, "claude")).await.unwrap()
        };
        let session_id = session["id"].as_str().unwrap().to_string();

        let policy = {
            let ws = ws_str.clone();
            db_handle
                .call(move |conn| {
                    store::save_policy(
                        conn,
                        &json!({
                            "enabled": false,
                            "approvedVerificationChecksByWorkspace": { &ws: ["test"] },
                            "cliReviewByWorkspace": { &ws: true }
                        }),
                    )
                })
                .await
                .unwrap()
        };

        if approve_commands {
            let ws = ws_str.clone();
            db_handle
                .call(move |conn| {
                    let set = CommandSet {
                        workspace_key: ws,
                        source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
                        origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                        commands: vec![ConsentCommand { name: "test".into(), command: "node check.cjs".into() }],
                    };
                    let req = consent::check_commands(conn, &set)?;
                    consent::decide(conn, req["id"].as_str().unwrap(), true, req["contentHash"].as_str().unwrap())?;
                    Ok(())
                })
                .await
                .unwrap();
        }

        let plan_payload = json!({
            "runId": RUN_ID,
            "planId": PLAN_ID,
            "status": "APPROVED",
            "revisionCount": 0,
            "planMarkdown": "交付接口",
            "originalGoal": "交付接口",
            "proposedTasks": tasks,
            "graphVersion": 1,
            "attachmentIds": [],
            "remainingStages": [[task_spec("next", &[])]],
            "planningInfo": {
                "source": "cli",
                "stage": 1,
                "stageCount": 2,
                "attempts": [],
                "elapsedMs": 1,
                "repair": false
            }
        });
        {
            let sid = session_id.clone();
            let pp = plan_payload.to_string();
            db_handle
                .call(move |conn| {
                    conn.execute(
                        "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                         VALUES (?1, ?2, 'claude', '主控', 'PLAN_APPROVAL_CARD', '交付接口', '[]', ?3, 10)",
                        params![format!("msg_plan_{n}"), &sid, pp],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
        }

        let mut run = json!({
            "runId": RUN_ID,
            "sessionId": &session_id,
            "phase": "PREPARING",
            "workspace": &ws_str,
            "workspaceKey": &ws_str,
            "repository": &repository,
            "originalBranch": "refs/heads/main",
            "originalSha": &baseline,
            "supervisorId": "claude",
            "allowAutoPublish": true,
            "schemaVersion": 1,
            "planId": PLAN_ID,
            "revisionCount": 0,
            "goal": "交付接口",
            "attachmentIds": [],
            "tasks": tasks,
            "threadIds": [],
            "lockedAgentIds": {},
            "policy": policy,
        });
        {
            let r = run.clone();
            run = db_handle.call(move |conn| runs::save_run(conn, RUN_ID, &r)).await.unwrap();
        }

        let unknown = point == Point::WorkerExitUnknown;
        let published = point == Point::PublishedUnsettled;

        if point != Point::ApprovedNotDispatched {
            let candidate = RunIntegration::open(&workspace, RUN_ID).await.unwrap();
            let worktrees = Worktrees::new(&data_dir);
            let mut task_threads = serde_json::Map::new();
            let mut thread_ids: Vec<Value> = Vec::new();
            for item in &tasks {
                let id = item["id"].as_str().unwrap().to_string();
                let done = !unknown && id == "api";
                let thread_input = json!({
                    "sessionId": &session_id,
                    "title": &id,
                    "agentId": "codex",
                    "agentName": "codex",
                    "status": if done { "DONE" } else if unknown { "RUNNING" } else { "PENDING" },
                    "progress": if done { 100 } else { 0 },
                    "executionSpec": item["executionSpec"],
                    "targetFiles": item["targetFiles"],
                    "attachments": [],
                    "latestLine": if done { "已回传" } else { "待处理" },
                    "logSnapshot": "",
                    "attempt": 1,
                    "maxAttempts": 3,
                    "receipt": if done {
                        json!({
                            "status": "PASSED",
                            "durationMs": 4,
                            "filesChanged": 1,
                            "additions": 1,
                            "deletions": 0,
                            "summary": "接口已交付",
                            "files": [],
                            "verifiedAt": 100
                        })
                    } else {
                        Value::Null
                    }
                });
                let created = db_handle.call(move |conn| runs::create_thread(conn, &thread_input)).await.unwrap();
                let tid = created["id"].as_str().unwrap().to_string();
                task_threads.insert(id, json!(&tid));
                thread_ids.push(json!(tid));
            }

            let api_tid = task_threads["api"].as_str().unwrap().to_string();
            let work = worktrees.prepare(&db_handle, &workspace, &session_id, &api_tid, Some(&baseline)).await.unwrap();
            std::fs::write(work.execution_path.join("api.txt"), if unknown { "未提交的手工修改\n" } else { "api verified\n" }).unwrap();

            let mut attempt = json!({
                "id": "first",
                "taskId": "api",
                "threadId": &api_tid,
                "agentId": "codex",
                "input": &baseline,
                "dependencies": {},
                "path": work.execution_path.to_string_lossy(),
                "branch": work.branch_name.as_deref().unwrap_or_default(),
                "startedAt": 1
            });

            if !unknown {
                let staged = candidate.stage(&work, &baseline, Some(&["api.txt".to_string()]), None).await.unwrap();
                assert!(!staged.files.is_empty());
                attempt["exitedAt"] = json!(2);
                attempt["exitCode"] = json!(0);
                attempt["receipt"] = json!("PASSED");
                attempt["before"] = json!(&baseline);
                attempt["after"] = json!(&staged.sha);
            }

            let sha = candidate.source_ref().await;
            let phase = if published {
                "PUBLISHING"
            } else if point == Point::Reviewing {
                "REVIEWING"
            } else {
                "RUNNING"
            };
            run["phase"] = json!(phase);
            run["threadIds"] = Value::Array(thread_ids);
            run["taskThreads"] = Value::Object(task_threads);
            run["attempts"] = json!([attempt]);
            run["creatingCandidate"] = json!(false);
            run["candidateBranch"] = json!(&candidate.candidate_branch);
            run["candidatePath"] = json!(candidate.execution_path.to_string_lossy());
            run["candidateSha"] = json!(&sha);
            if published {
                run["review"] = json!({
                    "sha": &sha,
                    "checks": ["test"],
                    "passed": true,
                    "reasons": ["已验收"]
                });
                run["publishIntent"] = json!(&sha);
                let (merged, note) = candidate.publish(&sha).await;
                assert!(merged, "seed publish failed: {note:?}");
            }
            let r = run.clone();
            db_handle.call(move |conn| runs::save_run(conn, RUN_ID, &r)).await.unwrap();
        }

        // Dropping the handle would leave its thread to close the connection later. The last close
        // folds the WAL back under an exclusive lock on the file, so the next `open_database` would
        // race it. `close` returns once the connection is closed.
        tokio::task::spawn_blocking(move || db_handle.close()).await.unwrap();

        Fixture {
            _permit: permit,
            _guard: guard,
            root,
            home,
            data_dir,
            workspace,
            claude_bin,
            codex_bin,
            session_id,
            baseline,
            tasks,
            state: None,
        }
    }

    fn cli_store_fixture(&self) -> Vec<Value> {
        vec![
            json!({
                "id": "claude",
                "name": "claude",
                "displayName": "Claude Code",
                "packageName": "@anthropic-ai/claude-code",
                "installed": true,
                "executablePath": self.claude_bin.to_string_lossy(),
                "version": "1.0.0-stub",
            }),
            json!({
                "id": "codex",
                "name": "codex",
                "displayName": "Codex CLI",
                "packageName": "@openai/codex",
                "installed": true,
                "executablePath": self.codex_bin.to_string_lossy(),
                "version": "1.0.0-stub",
            }),
        ]
    }

    pub(super) async fn shutdown_current(&mut self) {
        if let Some(st) = self.state.take() {
            st.orchestrator.shut_down();
            let lifecycles = crate::orchestrator::control::shut_down(&st).await;
            st.pty.stop_all(Duration::from_secs(3)).await;
            crate::orchestrator::control::settle(&st, lifecycles).await;
            let closing = st.clone();
            let _ = tokio::task::spawn_blocking(move || closing.db.close()).await;
            drop(st);
        }
    }

    /// Simulates a kernel restart: tears down the previous in-memory `AppState`, re-opens
    /// `history.db`, runs `runs::recover` and `recovery_ops::reconcile`, and returns the new
    /// `Shared` state.
    pub(super) async fn restart(&mut self) -> Shared {
        self.shutdown_current().await;
        let opened = db::open_database(&self.data_dir).unwrap();
        let database = Db::start(opened.conn);
        database.call(runs::recover).await.unwrap();
        let hub = Arc::new(Hub::default());
        let pty = PtyManager::new(worker_tap::wrap(crate::server::pty_events(hub.clone())));
        let state = Arc::new(AppState {
            access: Access::new(0, false),
            db: database,
            secrets: Arc::new(SecretBox::new(self.data_dir.join("secret.key"))),
            hub,
            pty,
            installs: install::Installs::default(),
            home: self.home.clone(),
            data_dir: self.data_dir.clone(),
            workspace: self.workspace.to_string_lossy().into_owned(),
            ui: None,
            cli_store: RwLock::new(self.cli_store_fixture()),
            first_installed_cli: "claude".into(),
            orchestrator: Orchestrator::default(),
            quotas: quota::Tracker::load(&self.data_dir),
            skills: skills::Library::open(&self.data_dir),
            relays: relays::Cache::default(),
            code_index: code_index::Indexer::default(),
        });
        worker_tap::bind(&state);
        recovery_ops::reconcile(&state).await;
        self.state = Some(state.clone());
        state
    }

    pub(super) async fn snapshot(&self) -> Value {
        if let Some(st) = &self.state {
            st.db.call(|conn| runs::get_run(conn, RUN_ID)).await.unwrap().unwrap()
        } else {
            let opened = db::open_database(&self.data_dir).unwrap();
            runs::get_run(&opened.conn, RUN_ID).unwrap().unwrap()
        }
    }

    pub(super) async fn save_snapshot(&self, run: &Value) {
        let r = run.clone();
        if let Some(st) = &self.state {
            st.db.call(move |conn| runs::save_run(conn, RUN_ID, &r)).await.unwrap();
        } else {
            let opened = db::open_database(&self.data_dir).unwrap();
            runs::save_run(&opened.conn, RUN_ID, &r).unwrap();
        }
    }

    async fn save_policy_checks(&self, checks: Value) {
        let ws = self.workspace.to_string_lossy().to_string();
        let patch = json!({ "approvedVerificationChecksByWorkspace": { ws: checks } });
        if let Some(st) = &self.state {
            st.db.call(move |conn| store::save_policy(conn, &patch)).await.unwrap();
        } else {
            let opened = db::open_database(&self.data_dir).unwrap();
            store::save_policy(&opened.conn, &patch).unwrap();
        }
    }

    pub(super) async fn messages(&self) -> Vec<Value> {
        let sid = self.session_id.clone();
        if let Some(st) = &self.state {
            st.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
        } else {
            let opened = db::open_database(&self.data_dir).unwrap();
            repo::list_messages(&opened.conn, &sid).unwrap()
        }
    }

    async fn next_stage_cards(&self) -> Vec<Value> {
        self.messages().await.into_iter().filter(|m| m["planPayload"]["previousPlanId"] == PLAN_ID).collect()
    }

    pub(super) async fn preview(&self, state: &Shared) -> Value {
        let sid = self.session_id.clone();
        let (session, runs_list) = state
            .db
            .call(move |conn| {
                let s = repo::get_session(conn, &sid)?.unwrap();
                let r = repo::list_managed_runs(conn, Some(&sid))?;
                Ok((s, r))
            })
            .await
            .unwrap();
        let previews = recovery::previews(state, &session, &runs_list).await.unwrap();
        previews.into_iter().find(|p| p["runId"] == RUN_ID).unwrap_or_else(|| panic!("expected recovery preview for {RUN_ID}"))
    }

    fn reflog(&self) -> String {
        git(&self.workspace, &["reflog", "show", "--format=%H", "refs/heads/main"])
    }

    pub(super) fn head(&self) -> String {
        git(&self.workspace, &["rev-parse", "HEAD"])
    }

    pub(super) fn stub_calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("stub-calls.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn worker_calls(&self) -> Vec<String> {
        self.stub_calls()
            .into_iter()
            .filter(|c| c["event"] == "worker")
            .map(|c| c["match"].as_str().unwrap_or_default().trim_start_matches("[执行单] ").trim().to_string())
            .collect()
    }

    fn review_calls(&self) -> Vec<String> {
        self.stub_calls()
            .into_iter()
            .filter(|c| c["event"] == "review")
            .filter_map(|c| c["candidateSha"].as_str().map(str::to_string))
            .collect()
    }

    async fn wait_for_feedback_and_phase(&self, target_phase: &str) {
        let started = Instant::now();
        loop {
            let msgs = self.messages().await;
            let has_feedback = msgs.iter().any(|m| m["type"] == "EXECUTION_FEEDBACK");
            let snap = self.snapshot().await;
            if has_feedback && snap["phase"] == target_phase {
                return;
            }
            if started.elapsed() > RECOVERY_TIMEOUT {
                panic!(
                    "timed out waiting for feedback + phase {target_phase}\nhas_feedback={has_feedback}\nsnap={snap}\nstub_calls={:?}",
                    self.stub_calls()
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn run_point_test(point: Point) {
    let mut f = Fixture::setup(point, true).await;
    let initial = f.snapshot().await;
    let original_history = f.reflog();

    let first = f.restart().await;
    assert_eq!(f.reflog(), original_history, "{}: reflog unchanged on boot", point.label());
    assert!(f.worker_calls().is_empty(), "{}: no workers called on boot", point.label());
    assert!(f.review_calls().is_empty(), "{}: no reviews called on boot", point.label());

    if point == Point::PublishedUnsettled {
        assert_eq!(f.snapshot().await["phase"], "PUBLISHED");
        assert_eq!(f.head(), initial["candidateSha"].as_str().unwrap());
        let _ = f.restart().await;
        assert_eq!(f.reflog(), original_history);
        let feedback_count = f.messages().await.iter().filter(|m| m["type"] == "EXECUTION_FEEDBACK").count();
        assert_eq!(feedback_count, 1);
        let cards = f.next_stage_cards().await;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["planPayload"]["previousStageSha"], initial["candidateSha"]);
        assert!(f.worker_calls().is_empty());
        f.shutdown_current().await;
        return;
    }

    let preview = f.preview(&first).await;
    assert_eq!(preview["phase"], "INTERRUPTED", "{}: preview={preview}", point.label());
    let expected_sha = initial["candidateSha"].as_str().unwrap_or(&f.baseline);
    assert_eq!(preview["expectedSha"], expected_sha);

    let resume_req = recovery_request(&preview, "resume");

    if point == Point::WorkerExitUnknown {
        assert_eq!(preview["tasks"][0]["status"], "blocked");
        assert_eq!(preview["tasks"][0]["remaining"], 2);
        assert_eq!(preview["tasks"][0]["files"], json!(["api.txt"]));
        let actions: Vec<&str> = preview["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!actions.contains(&"resume"), "resume must not be offered: {preview}");
        assert!(actions.contains(&"end"), "end must be offered: {preview}");

        assert!(recovery_ops::confirm(&first, &f.session_id, RUN_ID, &resume_req).await.is_err());

        let end_req = recovery_request(&preview, "end");
        let ended = recovery_ops::confirm(&first, &f.session_id, RUN_ID, &end_req).await.unwrap();
        assert_eq!(ended["duplicate"], false);

        let second = f.restart().await;
        let ended_again = recovery_ops::confirm(&second, &f.session_id, RUN_ID, &end_req).await.unwrap();
        assert_eq!(ended_again["duplicate"], true);

        assert_eq!(f.snapshot().await["cancelled"], true);
        let attempt_path = PathBuf::from(initial["attempts"][0]["path"].as_str().unwrap());
        assert_eq!(std::fs::read_to_string(attempt_path.join("api.txt")).unwrap(), "未提交的手工修改\n");
        assert_eq!(f.reflog(), original_history);
        assert!(f.worker_calls().is_empty());
        f.shutdown_current().await;
        return;
    }

    let expected_calls: Vec<String> = match point {
        Point::ApprovedNotDispatched => vec!["api".into()],
        Point::StagedFirstItem => vec!["docs".into()],
        Point::Reviewing => vec![],
        _ => unreachable!(),
    };
    let actions: Vec<&str> = preview["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(actions.contains(&"resume"), "{}: preview={preview}", point.label());
    let expected_first_status = if point == Point::ApprovedNotDispatched { "pending" } else { "reuse" };
    assert_eq!(preview["tasks"][0]["status"], expected_first_status);

    // Concurrent double-send of resume: exactly one claimed (duplicate: false), one duplicate (duplicate: true).
    let (r1, r2) = tokio::join!(
        recovery_ops::confirm(&first, &f.session_id, RUN_ID, &resume_req),
        recovery_ops::confirm(&first, &f.session_id, RUN_ID, &resume_req)
    );
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    let mut dups = vec![r1["duplicate"].as_bool().unwrap(), r2["duplicate"].as_bool().unwrap()];
    dups.sort();
    assert_eq!(dups, vec![false, true]);

    // Stale idempotencyKey with old revision must be rejected.
    let mut stale = resume_req.clone();
    stale["idempotencyKey"] = json!("stale");
    assert!(recovery_ops::confirm(&first, &f.session_id, RUN_ID, &stale).await.is_err());

    f.wait_for_feedback_and_phase("REVIEWED").await;
    let snap = f.snapshot().await;
    assert_eq!(snap["phase"], "REVIEWED", "summary={}", snap["summary"]);
    assert_eq!(snap["settled"], true, "settled must be true once feedback and REVIEWED are visible: {snap}");
    assert_eq!(f.reflog(), original_history, "reflog unchanged before publish");
    assert_eq!(f.worker_calls(), expected_calls);
    assert_eq!(snap["attempts"].as_array().map(Vec::len), Some(f.tasks.len()));
    if let Some(init_attempts) = initial["attempts"].as_array()
        && !init_attempts.is_empty()
    {
        assert_eq!(snap["attempts"][0], init_attempts[0]);
    }

    let reviewed = f.preview(&first).await;
    let reviewed_sha = reviewed["expectedSha"].as_str().unwrap().to_string();
    assert_eq!(f.review_calls(), vec![reviewed_sha.clone()]);
    let rev_actions: Vec<&str> = reviewed["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(rev_actions.contains(&"publish"), "publish must be offered: {reviewed}");

    let publish_req = recovery_request(&reviewed, "publish");
    let pub1 = recovery_ops::confirm(&first, &f.session_id, RUN_ID, &publish_req).await.unwrap();
    assert_eq!(pub1["duplicate"], false);

    let second = f.restart().await;
    let pub2 = recovery_ops::confirm(&second, &f.session_id, RUN_ID, &publish_req).await.unwrap();
    assert_eq!(pub2["duplicate"], true);

    assert_eq!(f.head(), reviewed_sha);
    assert_eq!(f.reflog(), format!("{reviewed_sha}\n{original_history}"));
    assert_eq!(git(&f.workspace, &["status", "--porcelain"]), "");
    for t in &f.tasks {
        let id = t["id"].as_str().unwrap();
        assert_eq!(git_raw(&f.workspace, &["show", &format!("{reviewed_sha}:{id}.txt")]), format!("{id} verified\n"));
        assert_eq!(
            std::fs::read_to_string(f.workspace.join(format!("{id}.txt"))).unwrap().replace("\r\n", "\n"),
            format!("{id} verified\n")
        );
    }
    assert_eq!(f.worker_calls(), expected_calls);
    assert_eq!(f.next_stage_cards().await.len(), 1);
    f.shutdown_current().await;
}

// The merge of a reviewed candidate is the user's own act: positions are not asked about it, so taking
// the review away from the reviewer afterwards does not hold it up. What was asked before still is.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_neither_stops_nor_replaces_the_users_own_merge() {
    let mut f = Fixture::setup(Point::Reviewing, true).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "resume")).await.unwrap();
    f.wait_for_feedback_and_phase("REVIEWED").await;
    let reviewed = f.snapshot().await["candidateSha"].clone();
    let limit = |may: bool| {
        state.db.call(move |conn| {
            let org::store::Org { revision, mut draft, .. } = org::store::load(conn)?;
            draft.enforced = true;
            draft.positions[0].grants.can_supervise = may;
            draft.positions[0].grants.can_review = may;
            let seat = json!({"agentId": "claude", "positionId": draft.positions[0].id, "departmentId": null, "reportsTo": null,
                "personalDuty": "", "limits": {}});
            draft.members = vec![serde_json::from_value(seat).unwrap()];
            assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
            Ok(())
        })
    };
    // Allowed by the position, but the check the plan was approved with is no longer granted.
    limit(true).await.unwrap();
    let publish = recovery_request(&f.preview(&state).await, "publish");
    f.save_policy_checks(json!([])).await;
    let refused = recovery_ops::confirm(&state, &f.session_id, RUN_ID, &publish).await.unwrap_err();
    assert_eq!((refused.code, f.head() == f.baseline), (Some("RECOVERY_CONFLICT"), true), "{}", refused.message);
    // Granted again, and the reviewer may no longer review.
    f.save_policy_checks(json!(["test"])).await;
    limit(false).await.unwrap();
    // The check is taken back once more, in the statement that records the click: nothing is merged.
    let gone = format!(
        "CREATE TRIGGER gone AFTER UPDATE ON app_settings WHEN json_extract(NEW.value_json, '$.phase') = 'PUBLISHING' BEGIN UPDATE
         app_settings SET value_json = json_set(value_json, '$.approvedVerificationChecksByWorkspace', json('{{}}')) WHERE key = '{}'; END",
        super::routing::POLICY_KEY
    );
    let claims = gone.replace("AFTER UPDATE", "AFTER INSERT").replace("gone", "gone_too");
    state.db.call(move |conn| Ok(conn.execute_batch(&format!("{gone};{claims}"))?)).await.unwrap();
    let publish = recovery_request(&f.preview(&state).await, "publish");
    let refused = recovery_ops::confirm(&state, &f.session_id, RUN_ID, &publish).await.unwrap_err();
    assert!(refused.message.contains("没有合入。当前工作区对检查“test”的自动验证批准已经撤掉了。"), "{}", refused.message);
    assert_eq!((f.head() == f.baseline, &f.snapshot().await["phase"]), (true, &json!("REVIEWED")));
    state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER gone; DROP TRIGGER gone_too")?)).await.unwrap();
    f.save_policy_checks(json!(["test"])).await;
    let mut publish = recovery_request(&f.preview(&state).await, "publish");
    publish["idempotencyKey"] = json!("matrix-publish-again");
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &publish).await.unwrap();
    assert_eq!((json!(f.head()), &f.snapshot().await["phase"]), (reviewed, &json!("PUBLISHED")));
    f.shutdown_current().await;
}

// TS: recovery-matrix.test.ts — 审批后未派发 · 独立恢复 1/3–3/3
#[tokio::test(flavor = "multi_thread")]
async fn point_1_approved_not_dispatched() {
    run_point_test(Point::ApprovedNotDispatched).await;
}

// PF2: claim 落盘后、派发前崩溃，重启后仍可再次续做到 REVIEWED
#[tokio::test(flavor = "multi_thread")]
async fn point_1_claimed_then_crashed_before_dispatch_can_resume_again() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    let original_history = f.reflog();
    let first = f.restart().await;
    let _preview = f.preview(&first).await;

    let mut snap = f.snapshot().await;
    snap["phase"] = json!("PREPARING");
    snap["resumed"] = json!(true);
    snap["settled"] = json!(false);
    snap["feedbackId"] = json!("");
    snap["publishIntent"] = json!("");
    f.save_snapshot(&snap).await;

    let second = f.restart().await;
    let after_restart = f.snapshot().await;
    assert_eq!(after_restart["phase"], "INTERRUPTED");
    assert_eq!(after_restart["interruptedPhase"], "PREPARING");

    let preview = f.preview(&second).await;
    let actions: Vec<&str> = preview["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(actions.contains(&"resume"), "expected resume action: {preview}");
    assert_eq!(preview["tasks"][0]["status"], "pending");

    let req = recovery_request(&preview, "resume");
    let res = recovery_ops::confirm(&second, &f.session_id, RUN_ID, &req).await.unwrap();
    assert_eq!(res["duplicate"], false);

    f.wait_for_feedback_and_phase("REVIEWED").await;
    assert_eq!(f.snapshot().await["phase"], "REVIEWED");
    assert_eq!(f.worker_calls(), vec!["api".to_string()]);
    assert_eq!(f.reflog(), original_history);
    f.shutdown_current().await;
}

// PF2: creatingCandidate=true 时重启仅提供 end，续做被拒且不消耗修订号或登记幂等键
#[tokio::test(flavor = "multi_thread")]
async fn point_1_candidate_creation_unknown_offers_only_end() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    let _first = f.restart().await;

    let mut snap = f.snapshot().await;
    snap["phase"] = json!("PREPARING");
    snap["resumed"] = json!(true);
    snap["settled"] = json!(false);
    snap["feedbackId"] = json!("");
    snap["publishIntent"] = json!("");
    snap["creatingCandidate"] = json!(true);
    f.save_snapshot(&snap).await;

    let second = f.restart().await;
    let preview = f.preview(&second).await;
    assert_eq!(preview["actions"], json!(["end"]), "preview={preview}");
    assert!(
        preview["reason"].as_str().unwrap_or_default().contains("候选创建结果未知"),
        "expected unknown candidate creation reason: {preview}"
    );

    let rev_before = f.snapshot().await["revision"].as_i64().unwrap();
    let req = recovery_request(&preview, "resume");
    assert!(recovery_ops::confirm(&second, &f.session_id, RUN_ID, &req).await.is_err());

    assert_eq!(f.snapshot().await["revision"].as_i64(), Some(rev_before));
    let claims: i64 = second
        .db
        .call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM app_settings WHERE key LIKE 'recovery_claim:%'", [], |r| r.get(0)).map_err(Into::into)
        })
        .await
        .unwrap();
    assert_eq!(claims, 0, "no recovery_claim should be recorded");
    assert!(f.worker_calls().is_empty());
    f.shutdown_current().await;
}

// PF2: 原目标分支前进后，续做在 claim 之前被拒，不消耗修订号、不建分支、不登记幂等键
#[tokio::test(flavor = "multi_thread")]
async fn point_1_target_advanced_is_refused_before_claim() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    let rev_before = f.snapshot().await["revision"].as_i64().unwrap();

    git(&f.workspace, &["commit", "--allow-empty", "-m", "advance"]);

    let req = recovery_request(&preview, "resume");
    let err = recovery_ops::confirm(&state, &f.session_id, RUN_ID, &req).await.unwrap_err();
    assert!(err.message.contains("原目标已前进"), "unexpected error: {}", err.message);

    assert_eq!(f.snapshot().await["revision"].as_i64(), Some(rev_before));
    let claims: i64 = state
        .db
        .call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM app_settings WHERE key LIKE 'recovery_claim:%'", [], |r| r.get(0)).map_err(Into::into)
        })
        .await
        .unwrap();
    assert_eq!(claims, 0, "no recovery_claim should be recorded");
    assert_eq!(git(&f.workspace, &["branch", "--list", "agentoffice/*"]), "");
    assert!(f.worker_calls().is_empty());
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn point_2_worker_exit_unknown() {
    run_point_test(Point::WorkerExitUnknown).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn point_3_staged_first_item() {
    run_point_test(Point::StagedFirstItem).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn point_4_reviewing() {
    run_point_test(Point::Reviewing).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn point_5_published_unsettled() {
    run_point_test(Point::PublishedUnsettled).await;
}

// -----------------------------------------------------------------------------------------------
// 7 invalid evidence variants: restart must refuse to settle and leave HEAD + cards untouched.
// -----------------------------------------------------------------------------------------------

async fn run_invalid_evidence(variant: &str) {
    let mut f = Fixture::setup(Point::PublishedUnsettled, true).await;
    let mut run = f.snapshot().await;
    match variant {
        "checks" => {
            run["review"]["checks"] = json!([]);
            f.save_snapshot(&run).await;
        }
        "candidate" => {
            run["review"]["sha"] = json!(&f.baseline);
            f.save_snapshot(&run).await;
        }
        "attempt" => {
            run["attempts"] = json!([]);
            f.save_snapshot(&run).await;
        }
        "branch" => {
            git(&f.workspace, &["switch", "-c", "other"]);
        }
        "advanced" => {
            // Another history than the merge: with the result below it, it still has the result (next test).
            git(&f.workspace, &["reset", "--hard", &f.baseline]);
            git(&f.workspace, &["commit", "--allow-empty", "-m", "new target"]);
        }
        "squash" => {
            git(&f.workspace, &["reset", "--soft", &f.baseline]);
            git(&f.workspace, &["commit", "-m", "same tree different SHA"]);
            let cand_sha = run["candidateSha"].as_str().unwrap();
            assert_eq!(
                git(&f.workspace, &["rev-parse", "HEAD^{tree}"]),
                git(&f.workspace, &["rev-parse", &format!("{cand_sha}^{{tree}}")])
            );
            assert_ne!(f.head(), cand_sha);
        }
        "revoked" => {
            f.save_policy_checks(json!([])).await;
        }
        other => panic!("unknown variant {other}"),
    }

    let head = f.head();
    let _ = f.restart().await;
    assert_eq!(f.head(), head, "variant={variant}: HEAD must not move");
    assert_eq!(f.snapshot().await["phase"], "INTERRUPTED", "variant={variant}: must stay INTERRUPTED");
    assert_eq!(f.next_stage_cards().await.len(), 0, "variant={variant}: no next-stage card");
    assert!(f.worker_calls().is_empty(), "variant={variant}: no worker calls");
    assert!(f.review_calls().is_empty(), "variant={variant}: no review calls");
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_checks() {
    run_invalid_evidence("checks").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_candidate() {
    run_invalid_evidence("candidate").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_attempt() {
    run_invalid_evidence("attempt").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_branch() {
    run_invalid_evidence("branch").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_advanced() {
    run_invalid_evidence("advanced").await;
}

/// The user, or a hook of the project, committed on top of the merge before the kernel came back.
#[tokio::test(flavor = "multi_thread")]
async fn a_target_that_went_on_from_the_result_still_has_it() {
    let mut f = Fixture::setup(Point::PublishedUnsettled, true).await;
    git(&f.workspace, &["commit", "--allow-empty", "-m", "new target"]);
    let (head, before) = (f.head(), f.reflog());
    let _ = f.restart().await;
    let run = f.snapshot().await;
    assert_eq!((&run["phase"], &run["settled"]), (&json!("PUBLISHED"), &json!(true)), "{run}");
    let told = run["summary"].as_str().unwrap();
    assert!(told.contains("已核对提交并补记") && told.contains("又有了新的提交"), "{told}");
    assert_eq!((f.head(), f.reflog()), (head, before));
    assert_eq!(f.next_stage_cards().await.len(), 1);
    assert!(f.worker_calls().is_empty() && f.review_calls().is_empty());
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_squash() {
    run_invalid_evidence("squash").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_evidence_revoked() {
    run_invalid_evidence("revoked").await;
}

/// A merge is first recorded: when that fails nothing is merged, and the user is told why and where
/// the result is.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_merged_when_the_merge_cannot_be_recorded_first() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    let history = f.reflog();
    let state = f.restart().await;
    // Approved, so with the lists the user was shown: without them nobody starts.
    let mut run = f.snapshot().await;
    let (st, supervisor) = (state.clone(), run["supervisorId"].as_str().unwrap().to_string());
    let crew = state
        .db
        .call(move |conn| crate::orchestrator::lineup::Crew::read(&st, conn, &supervisor, None, None, Default::default()))
        .await
        .unwrap();
    run["routes"] = crew.routes(&f.tasks, &Default::default());
    f.save_snapshot(&run).await;
    let refuse = |conn: &mut rusqlite::Connection| {
        Ok(["INSERT", "UPDATE"].iter().try_for_each(|event| {
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER refuse_{event} BEFORE {event} ON main.app_settings \
                 WHEN NEW.key LIKE 'orchestration_run:%' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING' \
                 BEGIN SELECT RAISE(ABORT, 'refused'); END"
            ))
        })?)
    };
    state.db.call(refuse).await.unwrap();
    let mut events = state.hub.tap_for_test();
    let opts = crate::orchestrator::dispatch::DispatchOptions { run_id: RUN_ID.into(), allow_auto_publish: true, ..Default::default() };
    crate::orchestrator::dispatch::dispatch(&state, &f.session_id, &f.tasks, "交付接口", opts).await.unwrap();
    let ended = async { while events.recv().await.unwrap()["message"]["type"] != "EXECUTION_FEEDBACK" {} };
    tokio::time::timeout(RECOVERY_TIMEOUT, ended).await.expect("the run ends");
    assert_eq!(f.reflog(), history, "merged without a record of it");
    assert_eq!(f.snapshot().await["phase"], "REVIEWED");
    let said = f.messages().await.into_iter().find(|m| m["type"] == "EXECUTION_FEEDBACK").unwrap();
    let branch = f.snapshot().await["candidateBranch"].as_str().unwrap().to_string();
    let told = said["content"].as_str().unwrap();
    assert!(told.contains("没法先记下这次合入") && told.contains(&branch), "{told}");
    assert_ne!(git(&f.workspace, &["rev-parse", &branch]), f.baseline, "the result is kept");
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// Manual fast-forward after resume: must explicitly call checkDelivery, never auto-card on reboot.
// -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn manual_fast_forward_after_resume_requires_explicit_check() {
    let mut f = Fixture::setup(Point::PublishedUnsettled, true).await;
    let mut run = f.snapshot().await;
    let candidate_sha = run["candidateSha"].as_str().unwrap().to_string();
    run["phase"] = json!("REVIEWED");
    run["resumed"] = json!(true);
    run["settled"] = json!(true);
    run["publishIntent"] = json!("");
    f.save_snapshot(&run).await;

    let state = f.restart().await;
    assert_eq!(f.next_stage_cards().await.len(), 0, "restart must not issue next-stage card without publishIntent");

    let rev = f.snapshot().await["revision"].clone();
    recovery_ops::check_delivery(&state, &f.session_id, RUN_ID, &json!({"candidate": &candidate_sha, "revision": rev})).await.unwrap();

    assert_eq!(f.next_stage_cards().await.len(), 1);
    assert_eq!(f.snapshot().await["publishIntent"], candidate_sha);
    assert_eq!(f.snapshot().await["phase"], "PUBLISHED");
    assert!(f.worker_calls().is_empty());
    assert!(f.review_calls().is_empty());
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// AF09 checkpoints (default 1 repeat; set AF_AF09_REPEATS=10 for stress mode).
// -----------------------------------------------------------------------------------------------

fn af09_repeats() -> usize {
    std::env::var("AF_AF09_REPEATS").ok().and_then(|v| v.parse::<usize>().ok()).filter(|&n| n >= 1).unwrap_or(1)
}

async fn run_af09(checkpoint: &str) {
    let repeats = af09_repeats();
    for i in 1..=repeats {
        let started = Instant::now();
        let point = if checkpoint == "合入前" { Point::Reviewing } else { Point::PublishedUnsettled };
        let mut f = Fixture::setup(point, true).await;
        let sha = f.snapshot().await["candidateSha"].as_str().unwrap().to_string();

        if checkpoint == "合入前" {
            let mut run = f.snapshot().await;
            run["phase"] = json!("PUBLISHING");
            run["publishIntent"] = json!(&sha);
            run["review"] = json!({"sha": &sha, "checks": ["test"], "passed": true, "reasons": ["独立验收完成"]});
            f.save_snapshot(&run).await;
        } else if checkpoint == "下一张卡已创建" {
            let _ = f.restart().await;
            assert_eq!(f.next_stage_cards().await.len(), 1);
            let mut run = f.snapshot().await;
            run["settled"] = json!(false);
            f.save_snapshot(&run).await;
        }

        let before = f.reflog();
        let files: Vec<&str> =
            if checkpoint == "合入前" { vec!["package.json", "check.cjs"] } else { vec!["package.json", "check.cjs", "api.txt"] };
        let read_files = |ws: &Path| -> Vec<String> { files.iter().map(|p| std::fs::read_to_string(ws.join(p)).unwrap()).collect() };
        let original = read_files(&f.workspace);

        let _ = f.restart().await;
        let _ = f.restart().await;

        assert_eq!(f.reflog(), before);
        assert_eq!(read_files(&f.workspace), original);
        let cards = f.next_stage_cards().await;
        assert_eq!(cards.len(), if checkpoint == "合入前" { 0 } else { 1 });
        if let Some(card) = cards.first() {
            assert_eq!(card["planPayload"]["status"], "PENDING");
            assert_eq!(card["planPayload"]["previousStageSha"], sha);
        }
        let target_head = f.head();
        assert_eq!(target_head, if checkpoint == "合入前" { f.baseline.as_str() } else { sha.as_str() });
        assert!(f.worker_calls().is_empty());
        assert!(f.review_calls().is_empty());

        let elapsed_ms = started.elapsed().as_millis();
        println!(
            "AF09 {}",
            json!({
                "checkpoint": checkpoint,
                "i": i,
                "base": f.baseline,
                "sha": sha,
                "target": target_head,
                "cards": cards.len(),
                "workers": f.worker_calls().len(),
                "reviews": f.review_calls().len(),
                "elapsedMs": elapsed_ms,
            })
        );
        f.shutdown_current().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn af09_before_merge() {
    run_af09("合入前").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn af09_after_ff_unsettled() {
    run_af09("快进后未记账").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn af09_next_card_created() {
    run_af09("下一张卡已创建").await;
}

// -----------------------------------------------------------------------------------------------
// Workspace command consent gate on a resumed run (from workspace-command-consent.test.ts).
// -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn resumed_run_is_still_held_by_workspace_command_consent_gate() {
    let mut f = Fixture::setup(Point::Reviewing, false).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    assert!(preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "resume")), "expected resume action: {preview}");
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "resume")).await.unwrap();

    f.wait_for_feedback_and_phase("BLOCKED").await;
    let snap = f.snapshot().await;
    assert_eq!(snap["settled"], true, "settled must be true once feedback and BLOCKED are visible: {snap}");
    assert_eq!(snap["blockReason"], "CHECK_PERMISSION", "snap={snap}");

    let feedback = f.messages().await.into_iter().rfind(|m| m["type"] == "EXECUTION_FEEDBACK").expect("EXECUTION_FEEDBACK message");
    let content = feedback["content"].as_str().unwrap_or_default();
    assert!(content.contains("node check.cjs"), "feedback must name command: {content}");
    assert!(content.contains("package.json"), "feedback must name source: {content}");

    let ws = f.workspace.to_string_lossy().to_string();
    let reqs = state.db.call(move |conn| consent::list_requests(conn, Some(&ws))).await.unwrap();
    assert_eq!(reqs.len(), 1, "expected 1 pending command request: {reqs:?}");
    assert_eq!(reqs[0]["status"], "pending");
    assert_eq!(reqs[0]["commands"], json!([{"name": "test", "command": "node check.cjs"}]));
    assert!(f.review_calls().is_empty(), "review must not run without check approval");
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// Legacy snapshot without schemaVersion is refused on recovery (from recovery-repository.test.ts).
// -----------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn legacy_snapshot_without_schema_version_is_refused() {
    let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
    {
        let opened = db::open_database(&f.data_dir).unwrap();
        opened
            .conn
            .execute(
                "INSERT INTO app_settings (key, value_json, updated_at) VALUES ('orchestration_run:old', ?1, 1)",
                params![
                    json!({
                        "runId": "old",
                        "sessionId": &f.session_id,
                        "workspace": f.workspace.to_string_lossy(),
                        "threadIds": [],
                        "phase": "RUNNING",
                        "originalSha": "old",
                        "goal": "旧记录"
                    })
                    .to_string()
                ],
            )
            .unwrap();
    }

    let state = f.restart().await;
    let old = state.db.call(|conn| runs::get_run(conn, "old")).await.unwrap().unwrap();
    assert!(old["schemaVersion"].is_null(), "legacy snapshot must not gain schemaVersion on restart");
    assert_eq!(old["phase"], "INTERRUPTED");

    let req = json!({
        "action": "resume",
        "revision": old["revision"],
        "expectedSha": "",
        "idempotencyKey": "legacy-resume"
    });
    assert!(recovery_ops::confirm(&state, &f.session_id, "old", &req).await.is_err());
    f.shutdown_current().await;
}

// -----------------------------------------------------------------------------------------------
// Non-success terminal finish invariant: settled is true and revision is final at MESSAGE_ADDED.
// -----------------------------------------------------------------------------------------------

async fn assert_non_success_settled_at_feedback_event(approve_checks: bool, expected_phase: &str) {
    let mut f = Fixture::setup(Point::Reviewing, approve_checks).await;
    let state = f.restart().await;
    let preview = f.preview(&state).await;
    let mut events = state.hub.tap_for_test();
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "resume")).await.unwrap();

    let deadline = Instant::now() + RECOVERY_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for EXECUTION_FEEDBACK event ({expected_phase})");
        let ev = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("timed out waiting for hub event")
            .expect("hub event channel closed");
        if ev["type"] == "MESSAGE_ADDED" && ev["message"]["type"] == "EXECUTION_FEEDBACK" {
            break;
        }
    }

    let at_event = f.snapshot().await;
    assert_eq!(at_event["phase"], expected_phase, "phase at MESSAGE_ADDED: {at_event}");
    assert_eq!(at_event["settled"], true, "settled must already be true at MESSAGE_ADDED ({expected_phase}): {at_event}");
    let rev_at_event = at_event["revision"].as_i64().expect("revision at MESSAGE_ADDED");

    // finish() holds the run lock from start to return, so acquiring it waits until finish() exits.
    if let Some((run_ref, _)) = state.orchestrator.registry().run(RUN_ID) {
        let _guard = run_ref.lock().await;
    }

    let after_finish = f.snapshot().await;
    assert_eq!(
        after_finish["revision"].as_i64(),
        Some(rev_at_event),
        "revision must not advance after MESSAGE_ADDED ({expected_phase}): before={at_event}, after={after_finish}"
    );
    assert_eq!(after_finish["settled"], true, "settled after finish ({expected_phase}): {after_finish}");
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn non_success_finish_is_settled_and_revision_stable_at_feedback_event() {
    assert_non_success_settled_at_feedback_event(true, "REVIEWED").await;
    assert_non_success_settled_at_feedback_event(false, "BLOCKED").await;
}

// -----------------------------------------------------------------------------------------------
// Secondary checkpoint recovery (MT2 Group 2). Plan approval and dispatch advice live in
// `plan_approval_tests.rs`.
// -----------------------------------------------------------------------------------------------

// TS: exit-checkpoint.test.ts — 二次中断：已确认但尚未开工的新线程不重复计费，映射不一致则停止
#[tokio::test(flavor = "multi_thread")]
async fn secondary_interruption_queued_checkpoint_thread_does_not_double_charge_and_stops_on_mismatch() {
    let mut f = Fixture::setup(Point::WorkerExitUnknown, true).await;
    let boot = f.restart().await;
    let codex_model = boot
        .agents(Some("claude".into()))
        .await
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == "codex")
        .and_then(|a| {
            a["quota"]["modelId"]
                .as_str()
                .filter(|m| !m.is_empty())
                .or_else(|| a["modelId"].as_str().filter(|m| !m.is_empty()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| "default-model".into());

    let mut snap = f.snapshot().await;
    let orig_tid = snap["attempts"][0]["threadId"].as_str().unwrap().to_string();
    let attempt_path = snap["attempts"][0]["path"].as_str().unwrap().to_string();
    let queued_tid = "thr_queued_second".to_string();

    {
        let orig_tid_c = orig_tid.clone();
        let attempt_path_c = attempt_path.clone();
        let queued_tid_c = queued_tid.clone();
        let sid = f.session_id.clone();
        let spec = f.tasks[0]["executionSpec"].clone();
        let files = f.tasks[0]["targetFiles"].clone();
        boot.db
            .call(move |conn| {
                runs::update_thread(
                    conn,
                    &orig_tid_c,
                    &json!({
                        "status": "FAILED",
                        "worktreePath": &attempt_path_c,
                        "receipt": {"status": "FAILED", "durationMs": 5, "filesChanged": 1, "additions": 1, "deletions": 0, "exitCode": 17}
                    }),
                )?;
                runs::create_thread(
                    conn,
                    &json!({
                        "id": &queued_tid_c,
                        "sessionId": &sid,
                        "agentId": "codex",
                        "agentName": "codex",
                        "title": "api",
                        "status": "PENDING",
                        "progress": 0,
                        "latestLine": "等待可用工位",
                        "executionSpec": spec,
                        "targetFiles": files,
                        "attachments": [],
                        "logSnapshot": "",
                        "attempt": 2,
                        "maxAttempts": 3
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    snap["phase"] = json!("PREPARING");
    snap["resumed"] = json!(true);
    snap["lockedAgentIds"] = json!({"api": "codex"});
    snap["threadIds"] = json!([&queued_tid]);
    snap["taskThreads"] = json!({"api": &queued_tid});
    snap["attempts"][0]["exitedAt"] = json!(100);
    snap["attempts"][0]["exitCode"] = json!(17);
    snap["attempts"][0]["receipt"] = json!("FAILED");
    snap["attempts"][0]["checkpoint"] = json!({
        "kind": "cli-exit",
        "agentId": "codex",
        "model": codex_model,
        "exitCode": 17,
        "pendingThreadId": &queued_tid
    });
    f.save_snapshot(&snap).await;

    let state = f.restart().await;
    let preview = f.preview(&state).await;
    assert_eq!(preview["tasks"][0]["remaining"], 2, "preview={preview}");
    assert_eq!(preview["tasks"][0]["checkpoint"]["exitCode"], 17, "preview={preview}");
    assert!(preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "resume")), "expected resume action: {preview}");

    let mut broken = f.snapshot().await;
    broken["attempts"][0]["checkpoint"]["pendingThreadId"] = json!("unknown");
    f.save_snapshot(&broken).await;

    let preview_broken = f.preview(&state).await;
    assert_eq!(preview_broken["actions"], json!(["end"]), "preview_broken={preview_broken}");
    f.shutdown_current().await;
}

#[path = "last_look_tests.rs"]
pub(super) mod last_look;
