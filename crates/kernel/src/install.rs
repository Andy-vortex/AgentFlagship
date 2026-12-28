//! One-click CLI install (`POST /api/cli-store/{id}/install`), mirroring the fork's
//! `scanner/cli-installer.ts` and `scanner/install-policy.ts`.
//!
//! Only a command from the built-in CLI table runs, and only when it is a plain package-manager
//! install (`classifyInstallCommand`); anything that downloads a script, needs `sudo` or a shell is
//! answered with a `FAILED` progress event telling the user to run it in their own terminal. The
//! install runs through the child process layer: argv only, no shell, worker environment, the
//! home folder as working folder, a 10 minute limit, and the whole process group is stopped on
//! timeout or shutdown. Progress goes out as `CLI_INSTALL_PROGRESS`; at the end the CLI store is
//! scanned again and `AGENTS_UPDATED` is sent.
//!
//! The contract's route has no request body, so the confirmation the user gives before an
//! install is the desktop UI's (CliInstallButton); the kernel cannot require it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::cli::{BUILTIN_CLIS, manual_install_reason};
use crate::process::{self, Output, Spec};
use crate::server::Shared;

/// `DEFAULT_INSTALL_TIMEOUT_MS`.
pub const INSTALL_TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
/// Longest log line sent with a progress event.
const LOG_LINE_CHARS: usize = 200;

/// Installs in progress, by CLI id, with their last progress figure.
#[derive(Default, Clone)]
pub struct Installs(Arc<Mutex<HashMap<String, u8>>>);

impl Installs {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, u8>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Marks an install as started; false when one is already running for this id.
    fn begin(&self, id: &str) -> bool {
        let mut map = self.map();
        if map.contains_key(id) {
            return false;
        }
        map.insert(id.to_string(), 5);
        true
    }

    fn set(&self, id: &str, progress: u8) {
        if let Some(entry) = self.map().get_mut(id) {
            *entry = progress;
        }
    }

    fn end(&self, id: &str) {
        self.map().remove(id);
    }

    /// `installing` and `installProgress` of a CLI store item (`getCachedCliStore`).
    pub fn overlay(&self, item: &mut Map<String, Value>) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        match self.map().get(id) {
            Some(progress) => {
                item.insert("installing".into(), json!(true));
                item.insert("installProgress".into(), json!(progress));
            }
            None => {
                item.insert("installing".into(), json!(false));
                item.remove("installProgress");
            }
        }
    }
}

/// What the install of one CLI id would do.
#[derive(Debug, PartialEq)]
pub enum Plan {
    Unknown,
    Manual(&'static str),
    InApp { display_name: &'static str, shown: &'static str, program: String, args: Vec<String> },
}

pub fn plan_for(id: &str) -> Plan {
    let Some(def) = BUILTIN_CLIS.iter().find(|d| d.id == id) else { return Plan::Unknown };
    if let Some(reason) = manual_install_reason(def.install_command) {
        return Plan::Manual(reason);
    }
    let mut words = def.install_command.split_whitespace().map(str::to_string);
    let program = words.next().unwrap_or_default();
    Plan::InApp { display_name: def.display_name, shown: def.install_command, program, args: words.collect() }
}

fn event(cli_id: &str, status: &str, progress: u8, log_line: &str, error: Option<&str>) -> Value {
    let mut payload = json!({ "cliId": cli_id, "status": status, "progress": progress, "logLine": log_line });
    if let Some(error) = error {
        payload["error"] = json!(error);
    }
    payload
}

/// `estimateProgress`, including its first test, which compares a lower-cased line with
/// `idealTree` and so never matches (kept for identical figures).
fn estimate_progress(line: &str, current: u8) -> u8 {
    let lower = line.to_lowercase();
    if lower.contains("idealTree") || lower.contains("collecting") || lower.contains("resolving") {
        return current.max(28);
    }
    if lower.contains("reify") || lower.contains("downloading") || lower.contains("http fetch") {
        return current.max(72.min(current + 6));
    }
    if lower.contains("building") || lower.contains("installing collected") || lower.contains("added") {
        return current.max(88);
    }
    92.min(current + 2)
}

/// Removes `ESC [ digits/semicolons letter` sequences, as the TypeScript installer does.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            let mut look = chars.clone();
            look.next();
            let mut consumed = 1;
            let mut ended = false;
            for next in look {
                consumed += 1;
                if next.is_ascii_digit() || next == ';' {
                    continue;
                }
                ended = next.is_ascii_alphabetic();
                break;
            }
            if ended {
                for _ in 0..consumed {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// How an install ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    Completed,
    Failed {
        log_line: String,
        error: String,
    },
    /// The process could not be started; no rescan follows (as in the TypeScript kernel).
    NotStarted(String),
}

/// Runs one install command and reports each output line; returns how it ended.
pub async fn run_install(
    program: &str,
    args: &[String],
    cwd: &Path,
    limit: Duration,
    progress: impl Fn(u8, String) + Send + Sync + 'static,
) -> Ended {
    struct Lines {
        progress: u8,
        last_error: String,
    }
    let lines = Arc::new(Mutex::new(Lines { progress: 12, last_error: String::new() }));
    let seen = lines.clone();
    let sink: process::OutputSink = Arc::new(move |chunk: &str| {
        let clean = strip_ansi(chunk);
        let mut state = seen.lock().unwrap_or_else(|p| p.into_inner());
        for line in clean.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).trim()).filter(|l| !l.is_empty()) {
            let lower = line.to_lowercase();
            if lower.contains("error") || lower.contains("err!") {
                state.last_error = line.to_string();
            }
            state.progress = estimate_progress(line, state.progress);
            progress(state.progress, line.chars().take(LOG_LINE_CHARS).collect());
        }
    });
    let spec = Spec::new(program, args.iter().cloned()).cwd(cwd).time_limit(limit).output(Output::Stream(sink)).contain_subtree();
    let finished = match process::run(spec).await {
        Ok(finished) => finished,
        Err(error) => return Ended::NotStarted(error.to_string()),
    };
    if finished.timed_out {
        let minutes = (limit.as_secs_f64() / 60.0).round().max(1.0);
        let reason = format!("安装超时（超过 {minutes} 分钟），已停止等待；安装可能仍在后台进行，请稍后点「重新检测本机」查看结果");
        return Ended::Failed { log_line: reason.clone(), error: reason };
    }
    if finished.success() {
        return Ended::Completed;
    }
    let code = finished.code.map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    let last = lines.lock().unwrap_or_else(|p| p.into_inner()).last_error.clone();
    if last.is_empty() {
        Ended::Failed { log_line: format!("安装进程退出，错误码 {code}"), error: format!("Install exited with code {code}") }
    } else {
        Ended::Failed { log_line: last.clone(), error: last }
    }
}

fn send_progress(state: &Shared, payload: Value) {
    state.hub.broadcast(&json!({ "type": "CLI_INSTALL_PROGRESS", "payload": payload }));
}

async fn rescan_and_announce(state: &Shared) {
    let store = crate::cli::scan(&state.home).await;
    *state.cli_store.write().unwrap_or_else(|p| p.into_inner()) = store;
}

/// `cliInstaller.installCli`: answers at once through events; the HTTP route does not wait.
pub async fn install(state: Shared, cli_id: String) {
    install_with(state, cli_id, INSTALL_TIME_LIMIT, plan_for).await;
}

async fn install_with(state: Shared, cli_id: String, limit: Duration, plan: impl Fn(&str) -> Plan) {
    let (display_name, shown, program, args) = match plan(&cli_id) {
        Plan::Unknown => {
            let line = format!("未知的 CLI 工具 ID: {cli_id}");
            send_progress(&state, event(&cli_id, "FAILED", 0, &line, Some(&format!("Unknown CLI id: {cli_id}"))));
            return;
        }
        Plan::Manual(reason) => {
            let line = format!("{reason}，应用不会代为执行。请复制安装命令到你自己的终端运行，装好后点「重新检测本机」。");
            send_progress(&state, event(&cli_id, "FAILED", 0, &line, Some("Manual install required")));
            return;
        }
        Plan::InApp { display_name, shown, program, args } => (display_name, shown, program, args),
    };
    if !state.installs.begin(&cli_id) {
        return;
    }
    send_progress(&state, event(&cli_id, "STARTING", 5, &format!("正在准备安装 {display_name} ({shown})..."), None));

    let reporter = {
        let (state, cli_id) = (state.clone(), cli_id.clone());
        move |progress: u8, line: String| {
            state.installs.set(&cli_id, progress);
            send_progress(&state, event(&cli_id, "INSTALLING", progress, &line, None));
        }
    };
    let ended = run_install(&program, &args, &state.home, limit, reporter).await;
    state.installs.end(&cli_id);
    match ended {
        Ended::NotStarted(message) => {
            send_progress(&state, event(&cli_id, "FAILED", 0, &format!("无法启动安装进程: {message}"), Some(&message)));
            return;
        }
        Ended::Completed => {
            rescan_and_announce(&state).await;
            let path = state.cli_store().into_iter().find(|c| c["id"] == cli_id.as_str()).map(|c| c["executablePath"].clone());
            let mut payload = event(&cli_id, "COMPLETED", 100, &format!("{display_name} 安装完成！"), None);
            if let Some(path) = path.filter(|p| p.is_string()) {
                payload["executablePath"] = path;
            }
            send_progress(&state, payload);
        }
        Ended::Failed { log_line, error } => {
            rescan_and_announce(&state).await;
            send_progress(&state, event(&cli_id, "FAILED", 0, &log_line, Some(&error)));
        }
    }
    if let Err(error) = state.announce_agents(None).await {
        crate::logging::warn("CLI", "安装后刷新智能体列表失败", json!({ "error": error.message }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(script: &str) -> (String, Vec<String>) {
        ("node".into(), vec!["-e".into(), script.into()])
    }

    type Seen = Arc<Mutex<Vec<(u8, String)>>>;

    fn recorder() -> (Seen, impl Fn(u8, String) + Send + Sync + 'static) {
        let seen: Seen = Arc::default();
        let into = seen.clone();
        (seen, move |p, l| into.lock().unwrap().push((p, l)))
    }

    #[test]
    fn plans_follow_the_install_policy() {
        assert_eq!(plan_for("nope"), Plan::Unknown);
        match plan_for("claude") {
            Plan::InApp { program, args, .. } => {
                assert_eq!(program, "npm");
                assert_eq!(args, ["install", "-g", "@anthropic-ai/claude-code"]);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(plan_for("antigravity"), Plan::Manual(_)));
    }

    #[test]
    fn progress_and_ansi_handling_match_the_typescript_installer() {
        assert_eq!(strip_ansi("\u{1b}[32madded\u{1b}[0m 3 packages"), "added 3 packages");
        assert_eq!(strip_ansi("\u{1b}]x"), "\u{1b}]x");
        assert_eq!(estimate_progress("idealTree: timing", 12), 14);
        assert_eq!(estimate_progress("Collecting aider", 12), 28);
        assert_eq!(estimate_progress("http fetch GET 200", 70), 72);
        assert_eq!(estimate_progress("added 5 packages", 30), 88);
        assert_eq!(estimate_progress("noise", 91), 92);
    }

    #[tokio::test]
    async fn a_successful_install_reports_each_line() {
        let (program, args) =
            node("console.log('\\u001b[1mresolving\\u001b[0m deps\\n'); console.log('added 1 package'); console.error('x'.repeat(300))");
        let (seen, report) = recorder();
        let ended = run_install(&program, &args, &std::env::temp_dir(), Duration::from_secs(30), report).await;
        assert_eq!(ended, Ended::Completed);
        let seen = seen.lock().unwrap().clone();
        assert!(seen.contains(&(28, "resolving deps".into())), "{seen:?}");
        assert!(seen.iter().any(|(p, l)| *p == 88 && l == "added 1 package"), "{seen:?}");
        assert!(seen.iter().any(|(_, l)| l.chars().count() == LOG_LINE_CHARS), "{seen:?}");
    }

    #[tokio::test]
    async fn a_failed_install_reports_the_last_error_line_or_the_code() {
        let (program, args) = node("console.log('npm ERR! code E404'); console.log('done'); process.exit(3)");
        let (_, report) = recorder();
        let ended = run_install(&program, &args, &std::env::temp_dir(), Duration::from_secs(30), report).await;
        assert_eq!(ended, Ended::Failed { log_line: "npm ERR! code E404".into(), error: "npm ERR! code E404".into() });

        let (program, args) = node("process.exit(4)");
        let (_, report) = recorder();
        let ended = run_install(&program, &args, &std::env::temp_dir(), Duration::from_secs(30), report).await;
        assert_eq!(ended, Ended::Failed { log_line: "安装进程退出，错误码 4".into(), error: "Install exited with code 4".into() });
    }

    #[tokio::test]
    async fn an_install_past_its_limit_is_stopped() {
        let (program, args) = node("setInterval(() => {}, 1000)");
        let (_, report) = recorder();
        // The bound is on the wait itself: an installer that is never stopped must fail here, not hang the run.
        let cwd = std::env::temp_dir();
        let install = run_install(&program, &args, &cwd, Duration::from_millis(300), report);
        let ended = tokio::time::timeout(Duration::from_secs(10), install).await.expect("run_install must stop at its limit");
        // Audit item 25: killing the process tree does not stop an installer that a system
        // service runs (msiexec), so the text says only that waiting stopped.
        let expected = "安装超时（超过 1 分钟），已停止等待；安装可能仍在后台进行，请稍后点「重新检测本机」查看结果";
        assert_eq!(ended, Ended::Failed { log_line: expected.into(), error: expected.into() });
    }

    #[tokio::test]
    async fn a_missing_package_manager_is_reported_without_a_shell() {
        let (_, report) = recorder();
        let ended = run_install("agentflagship-no-such-tool", &[], &std::env::temp_dir(), Duration::from_secs(5), report).await;
        assert!(matches!(ended, Ended::NotStarted(_)), "{ended:?}");
    }

    #[test]
    fn installs_overlay_the_store_item() {
        let installs = Installs::default();
        assert!(installs.begin("codex"));
        assert!(!installs.begin("codex"));
        installs.set("codex", 40);
        let mut item = Map::new();
        item.insert("id".into(), json!("codex"));
        installs.overlay(&mut item);
        assert_eq!((item["installing"].clone(), item["installProgress"].clone()), (json!(true), json!(40)));
        installs.end("codex");
        installs.overlay(&mut item);
        assert_eq!(item["installing"], json!(false));
        assert!(!item.contains_key("installProgress"));
    }

    fn drain_progress(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, cli_id: &str) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if msg["type"] == "CLI_INSTALL_PROGRESS" && msg["payload"]["cliId"] == cli_id {
                out.push(msg["payload"].clone());
            }
        }
        out
    }

    fn is_installing(state: &Shared, cli_id: &str) -> bool {
        let mut item = Map::new();
        item.insert("id".into(), json!(cli_id));
        state.installs.overlay(&mut item);
        item["installing"].as_bool().unwrap_or(false)
    }

    // TS: cli-install-policy.test.ts — 内核拒绝执行只能手动安装的条目，不启动任何进程
    #[tokio::test]
    async fn install_refuses_manual_entries_without_starting_anything() {
        let manual: Vec<&str> = BUILTIN_CLIS.iter().filter(|d| matches!(plan_for(d.id), Plan::Manual(_))).map(|d| d.id).collect();
        assert!(!manual.is_empty(), "expected at least one Manual CLI entry");

        let (_dir, state) = crate::orchestrator::exit_confirm::test_state("install-manual");
        let mut rx = state.hub.tap_for_test();

        for id in manual {
            tokio::time::timeout(Duration::from_secs(20), install_with(state.clone(), id.to_string(), INSTALL_TIME_LIMIT, plan_for))
                .await
                .expect("manual install refusal must return promptly");
            let events = drain_progress(&mut rx, id);
            assert_eq!(events.len(), 1, "manual entry {id} must emit only a single FAILED event (no STARTING): {events:?}");
            let last = events.last().unwrap();
            assert_eq!(last["status"], json!("FAILED"), "{id}: {last}");
            assert!(last["logLine"].as_str().unwrap_or_default().contains("终端"), "{id}: {last}");
            assert!(!is_installing(&state, id), "{id} must not remain installing");
        }
    }

    // TS: cli-install-policy.test.ts — 包管理器安装直接启动包管理器本身，超时后停止进程
    #[tokio::test]
    async fn install_starts_the_package_manager_itself() {
        let (_dir, state) = crate::orchestrator::exit_confirm::test_state("install-ok");
        let mut rx = state.hub.tap_for_test();

        tokio::time::timeout(
            Duration::from_secs(20),
            install_with(state.clone(), "pf3-fake".into(), Duration::from_secs(15), |_| Plan::InApp {
                display_name: "Fake CLI",
                shown: "node -e console.log('added 1 package')",
                program: "node".into(),
                args: vec!["-e".into(), "console.log('added 1 package')".into()],
            }),
        )
        .await
        .expect("install_with must finish within 20 s");

        let events = drain_progress(&mut rx, "pf3-fake");
        let statuses: Vec<&str> = events.iter().filter_map(|e| e["status"].as_str()).collect();
        assert_eq!(statuses.first(), Some(&"STARTING"), "expected STARTING first: {events:?}");
        assert!(statuses.contains(&"INSTALLING"), "expected INSTALLING event: {events:?}");
        assert_eq!(statuses.last(), Some(&"COMPLETED"), "expected COMPLETED last: {events:?}");
        assert!(!is_installing(&state, "pf3-fake"));
    }

    // The list of members is refreshed last, from the database. When that fails the install itself has
    // ended: its result is sent, nothing stays marked as installing, and the same CLI can be installed again.
    #[tokio::test]
    async fn a_failed_refresh_of_the_members_leaves_the_install_finished() {
        let (_dir, state) = crate::orchestrator::exit_confirm::test_state("install-refresh-fails");
        state.db.close();
        assert!(state.announce_agents(None).await.is_err(), "the refresh must fail in this test");
        for (exit, last) in [(0, "COMPLETED"), (3, "FAILED")] {
            let mut rx = state.hub.tap_for_test();
            let install = install_with(state.clone(), "pf3-fake".into(), Duration::from_secs(15), |_| Plan::InApp {
                display_name: "Fake CLI",
                shown: "node -e <exit>",
                program: "node".into(),
                args: vec!["-e".into(), format!("process.exit({exit})")],
            });
            tokio::time::timeout(Duration::from_secs(20), install).await.expect("install_with must finish within 20 s");
            let mut events = Vec::new();
            while let Ok(message) = rx.try_recv() {
                events.push(message);
            }
            assert_eq!(events.first().map(|e| e["payload"]["status"].clone()), Some(json!("STARTING")), "{events:?}");
            assert_eq!(events.last().map(|e| e["payload"]["status"].clone()), Some(json!(last)), "{events:?}");
            assert!(events.iter().all(|e| e["type"] == "CLI_INSTALL_PROGRESS"), "no AGENTS_UPDATED without a member list: {events:?}");
            assert!(!is_installing(&state, "pf3-fake"));
        }
    }

    // TS: cli-install-policy.test.ts — 包管理器安装直接启动包管理器本身，超时后停止进程
    #[tokio::test]
    async fn install_past_its_limit_is_stopped_and_reported_once() {
        let (dir, state) = crate::orchestrator::exit_confirm::test_state("install-timeout");
        let mut rx = state.hub.tap_for_test();
        let heartbeat = dir.join("heartbeat.log");
        let heartbeat_arg = heartbeat.to_string_lossy().into_owned();
        let script =
            "const fs=require('fs'),p=process.argv[1];fs.appendFileSync(p,'x\\n');setInterval(()=>fs.appendFileSync(p,'x\\n'),50);";

        // The limit runs on a clock that stands still until the installer has written its first heartbeat, then
        // jumps past the limit. A paused tokio clock does not move while a blocking task runs, so however long a
        // busy machine takes to start node, the limit cannot be over before the child is up.
        let limit = Duration::from_millis(300);
        tokio::time::pause();
        let first_beat = heartbeat.clone();
        let started = tokio::task::spawn_blocking(move || {
            // Only against a hang; node normally starts in a fraction of a second.
            let guard = std::time::Instant::now() + Duration::from_secs(120);
            while std::fs::metadata(&first_beat).map(|m| m.len()).unwrap_or(0) == 0 {
                if std::time::Instant::now() >= guard {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            true
        });
        let install = tokio::spawn(install_with(state.clone(), "pf3-fake".into(), limit, move |_| Plan::InApp {
            display_name: "Fake Slow CLI",
            shown: "node -e <heartbeat>",
            program: "node".into(),
            args: vec!["-e".into(), script.into(), heartbeat_arg.clone()],
        }));
        let started = started.await.unwrap();
        let ended_early = install.is_finished();
        tokio::time::advance(limit).await;
        tokio::time::resume();
        assert!(started, "installer child process must have started and written heartbeat");
        assert!(!ended_early, "install_with must not end before its limit");
        tokio::time::timeout(Duration::from_secs(20), install).await.expect("install_with timeout must return within 20 s").unwrap();

        let len_at_return = std::fs::metadata(&heartbeat).map(|m| m.len()).unwrap_or(0);
        assert!(len_at_return > 0, "installer child process must have started and written heartbeat");

        let events = drain_progress(&mut rx, "pf3-fake");
        let finals: Vec<&Value> = events.iter().filter(|e| matches!(e["status"].as_str(), Some("FAILED" | "COMPLETED"))).collect();
        assert_eq!(finals.len(), 1, "expected exactly one terminal event: {events:?}");
        assert_eq!(finals[0]["status"], json!("FAILED"));
        assert!(finals[0]["logLine"].as_str().unwrap_or_default().contains("超时"), "expected timeout text: {}", finals[0]);
        assert!(!is_installing(&state, "pf3-fake"));

        // Wait 300 ms: no late FAILED/COMPLETED event arrives, and record heartbeat file length.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let late_events = drain_progress(&mut rx, "pf3-fake");
        let late_finals: Vec<&Value> =
            late_events.iter().filter(|e| matches!(e["status"].as_str(), Some("FAILED" | "COMPLETED"))).collect();
        assert!(late_finals.is_empty(), "late exit must not emit another result: {late_events:?}");

        let len_after_300ms = std::fs::metadata(&heartbeat).map(|m| m.len()).unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(600)).await;
        let len_after_900ms = std::fs::metadata(&heartbeat).map(|m| m.len()).unwrap_or(0);
        assert_eq!(len_after_900ms, len_after_300ms, "timed-out installer process must no longer be writing");
    }

    /// See `in_git_hook`: a package's install script may run git.
    #[tokio::test]
    async fn an_installer_does_not_get_the_git_variables_of_a_hook() {
        let Some(probe) =
            crate::process::git::tests::in_git_hook(concat!(module_path!(), "::an_installer_does_not_get_the_git_variables_of_a_hook"))
                .await
        else {
            return;
        };
        let ended = run_install(&probe.cli(), &[], &probe.own(), Duration::from_secs(60), |_, _| {}).await;
        assert!(matches!(ended, Ended::Completed));
        probe.check(&probe.own(), true);
    }
}
