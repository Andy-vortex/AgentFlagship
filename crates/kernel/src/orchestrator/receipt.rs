//! What a worker is asked and what its run delivered (`buildPurifiedCliArgs`,
//! `buildWorkerPromptParts` of ops-workers.ts and ops-prompts.ts, `collectExecutionReceipt`,
//! `isNonRetryableEnvFailure` and `buildReworkReason` of ops-receipts.ts, `collectDiff` of
//! worktree-manager.ts).

use serde_json::{Value, json};

use super::claude_quota::QuotaStop;
use super::claude_stream::ClaudeStreamParser;
use super::complexity::Level;
use super::lineup::Pinned;
use super::text::js_tail;
use super::{cleaner, delivery_check, readback, routing};
use crate::util;
use crate::worktree::{self, Answers, Context, Ended, NoAnswer, Worktrees};

pub struct Exit {
    pub code: Option<i64>,
    pub timed_out: bool,
    /// The CLI actually ran (`awaitingExit`).
    pub started: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// `buildPurifiedCliArgs` (orchestration-support.ts): the arguments and environment patch of each
/// worker CLI; any other CLI gets the prompt as its only argument. A blank model is no model.
pub fn cli_args(agent: &str, prompt: &str, dir: &str, level: Level, model: Option<&str>) -> (Vec<String>, Vec<(String, Option<String>)>) {
    let level = level.as_str();
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let with_model = |args: &mut Vec<String>, flag: &str| {
        if let Some(m) = model {
            args.extend([flag.to_string(), m.to_string()]);
        }
    };
    let mut env = Vec::new();
    let mut args;
    match agent {
        "claude" => {
            args = list(&[
                "-p",
                prompt,
                "--effort",
                level,
                "--permission-mode",
                "acceptEdits",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]);
            with_model(&mut args, "--model");
            env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(), Some("1".into())));
        }
        "codex" => {
            args = list(&[
                "exec",
                "-c",
                &format!("model_reasoning_effort={level}"),
                "--sandbox",
                "workspace-write",
                "--skip-git-repo-check",
                "--cd",
                dir,
            ]);
            with_model(&mut args, "-m");
            args.push(prompt.into());
        }
        "opencode" => {
            args = list(&["run", "--format", "json"]);
            with_model(&mut args, "-m");
            args.push(prompt.into());
        }
        "aider" => {
            args = list(&["--yes", "--no-auto-commits", "--no-pretty", "--stream", "--no-show-model-warnings"]);
            with_model(&mut args, "--model");
            args.extend(["--message".into(), prompt.into()]);
        }
        "antigravity" => {
            args = list(&["-p", prompt, "--output-format", "stream-json", "--effort", level, "--add-dir", dir]);
            with_model(&mut args, "--model");
        }
        "grok" => {
            args = list(&["-p", prompt, "--output-format", "streaming-json"]);
            with_model(&mut args, "-m");
            env.push(("GROK_DISABLE_AUTOUPDATER".into(), Some("1".into())));
        }
        "cursor" => {
            args = list(&["-p", "--output-format", "stream-json", "--stream-partial-output", "--workspace", dir]);
            with_model(&mut args, "--model");
            args.push(prompt.into());
        }
        "codebuddy" => {
            args = list(&["-p", prompt, "--output-format", "stream-json"]);
            with_model(&mut args, "--model");
        }
        "gemini" | "qwen" | "kimi" => {
            args = list(&["-p", prompt, "--output-format", "stream-json"]);
            with_model(&mut args, "-m");
        }
        "copilot" => {
            args = list(&["-p", prompt, "--output-format", "json", "--no-ask-user"]);
            with_model(&mut args, "--model");
        }
        _ => args = vec![prompt.into()],
    }
    (args, env)
}

/// The arguments and environment a member is started with. A model the user agreed to by name is told to the
/// tool itself, since left to its own settings it may use another one; one that keeps its own default is told none.
pub fn worker_args(pinned: &Pinned, prompt: &str, dir: &str, level: Level) -> (Vec<String>, Vec<(String, Option<String>)>) {
    cli_args(pinned.agent(), prompt, dir, level, pinned.model())
}

/// Whether `cli_args` can tell this tool which model to use.
pub fn takes_model(agent: &str) -> bool {
    let probe = "a-model";
    cli_args(agent, "", "", Level::Low, Some(probe)).0.iter().any(|arg| arg == probe)
}

/// The flags the thread log shows before the prompt (`effortFlagPreview` of ops-workers.ts).
pub fn cli_preview(agent: &str, level: Level, model: Option<&str>) -> String {
    let level = level.as_str();
    let model = model.filter(|m| !m.is_empty());
    let with = |flag: &str| model.map(|m| format!(" {flag} {m}")).unwrap_or_default();
    match agent {
        "claude" => format!("--effort {level}{}", with("--model")),
        "codex" => format!("-c model_reasoning_effort={level}{}", with("-m")),
        "antigravity" => format!("--effort {level} --output-format stream-json{}", with("--model")),
        "grok" => format!("--output-format streaming-json{}", with("-m")),
        "copilot" => format!("--output-format json{}", with("--model")),
        "cursor" | "codebuddy" | "gemini" | "qwen" | "kimi" => format!("--output-format stream-json{}", with("--model")),
        _ => model.map(|m| format!("-m {m}")).unwrap_or_default(),
    }
}

/// The worker prompt (`buildWorkerPromptParts`); the context blocks come from worker_prompt.rs.
pub fn prompt(thread: &Value, task: &Value, level: Level, preface: &str, revision: bool, blocks: &super::worker_prompt::Blocks) -> String {
    let mut prefix = Vec::new();
    let spec = s(thread, "executionSpec");
    if level != Level::Low && !spec.contains("[主控管理者派单指示]") {
        prefix.push(if preface.trim().is_empty() { routing::DEFAULT_WORKER_DISPATCH_PREFACE } else { preface.trim() }.to_string());
    }
    prefix.push("重要：不要把本次回答、思考过程或总结记录单独写成工作区文档文件（如 SUMMARY.md、REPORT.md）；但若用户明确要求制作网页、HTML、SVG、脚本或具体交付文件，请在当前工作区创建保存该成品文件，并在回复正文中完整输出可渲染代码块与文件落地路径。".into());
    prefix.push(blocks.prerequisite_hint.clone());
    prefix.push(blocks.blueprint.clone());
    prefix.push(blocks.duty.clone());
    prefix.push(blocks.persona.clone());
    prefix.retain(|p| !p.is_empty());
    let writing = task["writeScope"].as_array().is_some_and(|w| !w.is_empty()) && ["implement", "docs"].contains(&s(task, "role"));
    let rework = thread["reworkReason"].as_str().filter(|r| !r.is_empty());
    let resubmitting = writing && !revision && rework.is_some();
    let mut suffix = Vec::new();
    match level {
        Level::High => suffix.push("[推理模式: 深度思考] 请充分推演架构边界、异常路径与潜在副作用，确保实现严谨完备。".to_string()),
        Level::Low => suffix.push("[推理模式: 快速响应] 请直接切入主题并给出精炼准确的结果或最小必要修改。".to_string()),
        Level::Medium => {}
    }
    for block in [&blocks.delivery_hint, &blocks.memory, &blocks.context] {
        if !block.is_empty() {
            suffix.push(block.clone());
        }
    }
    suffix.push(format!("任务标题: {}", s(thread, "title")));
    let targets: Vec<&str> = thread["targetFiles"].as_array().map(|t| t.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if !targets.is_empty() {
        suffix.push(format!("目标文件: {}", targets.join(", ")));
    }
    if let Some(r) = rework {
        suffix.push(format!("{}{r}", if resubmitting { "本阶段缺项：" } else { "上次返工纠偏要求: " }));
        if let Some(receipt) = thread.get("receipt").filter(|r| r.is_object()) {
            let checks = receipt["testOutput"].as_str().map(|t| js_tail(t, 1000).to_string());
            let summary = super::text::js_head(s(receipt, "summary"), 500).to_string();
            suffix.push(format!("[上轮回执，仅作证据] {}", json!({"summary": summary, "checks": checks})));
        }
    }
    suffix.push(format!("执行规范:\n{spec}"));
    if !blocks.attachments.is_empty() {
        suffix.push(blocks.attachments.clone());
    }
    if writing {
        let mode = if revision {
            "候选修订：依据变更要求处理已交付的版本。"
        } else if resubmitting {
            "本阶段补交：上次交付未成立，继续完成原阶段，不切换版本。"
        } else {
            "当前阶段首次交付：按执行规范完成本阶段内容，后续里程碑不是本次任务。"
        };
        suffix.push(format!("[本次执行] {mode} 现在就使用文件编辑工具在当前工作树内完成修改，先写入并回读目标文件再回复。请只修改工作树文件，不要自己 git commit、不要换分支、不要改写历史。若执行规范明确分阶段，先交当前阶段的可检查产物，不要因最终验收标准不同而等候或跳步。无法执行则具体说明阻塞。"));
    }
    [prefix.join("\n\n"), "---".into(), suffix.join("\n\n")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

enum Collected {
    Files(Vec<Value>),
    /// Member switched branches, detached HEAD, or rewrote history so `base_commit` is no longer an ancestor.
    Drift(String),
}

/// `collectDiff` of worktree-manager.ts: the files a work tree changed against `ctx.base_commit`
/// (or `HEAD` when there is no base commit). `Err(NoAnswer)` when git gave no complete answer;
/// `Ok(Collected::Drift)` when the member switched branches, rewrote history, or modified `refs/stash`.
async fn collect_files(ctx: &Context, stash_before: Option<&Option<String>>) -> Result<Collected, NoAnswer> {
    let dir = &ctx.execution_path;
    if !ctx.is_git_worktree || !dir.exists() {
        return Ok(Collected::Files(vec![]));
    }
    let answers = Answers::never_reused();
    let base = ctx.base_commit.as_deref().filter(|b| !b.is_empty());
    if let Some(base) = base {
        let expected = ctx.branch_name.as_deref().unwrap_or_default();
        match answers.place(dir).await? {
            worktree::Place::Branch { branch, sha, .. } => {
                let actual = branch.strip_prefix("refs/heads/").unwrap_or(&branch);
                if !expected.is_empty() && actual != expected {
                    return Ok(Collected::Drift(format!(
                        "成员把工作树切到了分支 `{actual}`（派工分支是 `{expected}`），已停止核验且未自动重做，工作树 `{}` 和分支原样保留，请人工核对。",
                        dir.display()
                    )));
                }
                if sha != base && !answers.contains(dir, &sha, base).await? {
                    return Ok(Collected::Drift(format!(
                        "成员改写了提交历史（当前提交 `{}` 不再包含派工起点 `{}`），已停止核验且未自动重做，工作树 `{}` 和分支 `{actual}` 原样保留，请人工核对。",
                        super::text::js_head(&sha, 12),
                        super::text::js_head(base, 12),
                        dir.display()
                    )));
                }
            }
            worktree::Place::Detached { sha } => {
                return Ok(Collected::Drift(format!(
                    "成员让工作树处于游离 HEAD（提交 `{}`，离开了派工分支 `{expected}`），已停止核验且未自动重做，工作树 `{}` 原样保留，请人工核对。",
                    super::text::js_head(&sha, 12),
                    dir.display()
                )));
            }
            _ => {
                return Ok(Collected::Drift(format!(
                    "成员工作树的 Git 分支状态已偏离派工起点，已停止核验且未自动重做，工作树 `{}` 原样保留，请人工核对。",
                    dir.display()
                )));
            }
        }
        if let Some(before) = stash_before {
            let after = answers.tip(dir, "refs/stash").await?;
            if &after != before {
                return Ok(Collected::Drift(format!(
                    "成员在执行期间改动了仓库的 git stash（refs/stash 已变化），已停止核验且未自动重做，工作树 `{}` 原样保留，请人工核对（可用 `git stash list` 查看）。",
                    dir.display()
                )));
            }
        }
    }
    let shared = |p: &str| ctx.shared_links.iter().any(|l| p == l || p.starts_with(&format!("{l}/")));
    let mut out = Vec::new();
    // Only a file Git was told of is in its lists; one it did not take is still a new file.
    let mut inside = super::nested::Look::new(dir);
    for file in answers.untracked(dir).await?.into_iter().filter(|f| !shared(f)) {
        if inside.at(&file).is_err() {
            // Not named to Git: it would stay in the index. The read-back refuses it by its name.
            out.push(json!({"path": file, "additions": 0, "deletions": 0, "status": "added", "diff": ""}));
            continue;
        }
        match worktree::git(dir, &["--literal-pathspecs", "add", "-N", "--", &file]).await.done() {
            Ok(()) => {}
            Err(why) if why.ended == Ended::Exited => {
                out.push(json!({"path": file, "additions": 0, "deletions": 0, "status": "added", "diff": ""}));
            }
            Err(why) => return Err(why),
        }
    }
    let (counts, kinds) = match base {
        Some(base) => (answers.line_counts_from(dir, base).await?, answers.kinds_from(dir, base).await?),
        None => (answers.line_counts(dir).await?, answers.kinds(dir).await?),
    };
    for (more, less, path) in counts.into_iter().filter(|(_, _, path)| !shared(path)) {
        let kind = match kinds.get(&path).map(|k| &k[..1]) {
            Some("A") => "added",
            Some("D") => "deleted",
            _ => "modified",
        };
        let diff = match base {
            Some(base) => answers.patch_of_from(dir, base, &path).await?,
            None => answers.patch_of(dir, &path).await?,
        };
        let diff = super::text::js_head(&diff, 20_000);
        out.push(json!({"path": path, "additions": more.unwrap_or(0), "deletions": less.unwrap_or(0), "status": kind, "diff": diff}));
    }
    Ok(Collected::Files(out))
}

/// Structured failure code emitted on a thread's execution receipt when the worker command line
/// exceeds the platform limit and the CLI is refused before starting.
pub const PROMPT_TOO_LONG: &str = "PROMPT_TOO_LONG";

/// User-facing plain-language summary for a `PROMPT_TOO_LONG` refusal.
pub fn prompt_too_long_message(chars: usize) -> String {
    format!("这个任务的说明太长（约 {chars} 字），成员启动不了。请把任务拆小，或减少附件和前置说明。")
}

/// The same for the supervisor's own answer, where there is no task and nobody was dispatched.
pub fn supervisor_prompt_too_long_message(chars: usize) -> String {
    format!("这次对话的内容太长（约 {chars} 字），主控无法直接回答")
}

/// Minimum stripped UTF-16 code-unit length for a Windows `(os error 206)` diagnostic to count as
/// a command-line-too-long failure rather than a long-path error: `CreateProcessW` embeds the full
/// command line in its error text, so anything under half the 32,767-unit limit cannot be one.
const WINDOWS_206_MIN_UNITS: usize = 16_000;

/// Fallback classifier for OS command-line-too-long errors that bypassed pre-flight. Only for the error
/// of a start itself (`worker.rs`), whose answer then travels as [`ReceiptMeta::too_long`]: a thread's log
/// also holds what programs printed and is never asked.
/// Windows requires `(os error 206)` (`ERROR_FILENAME_EXCED_RANGE`) plus at least
/// [`WINDOWS_206_MIN_UNITS`] stripped UTF-16 code units; Unix checks `(os error 7)` (`E2BIG`) or
/// `argument list too long`. Split by OS because Windows error 7 is unrelated.
pub(super) fn spawn_too_long(log: &str, windows: bool) -> bool {
    let clean = super::text::strip_csi(log);
    if windows {
        clean.contains("(os error 206)") && super::text::js_len(&clean) >= WINDOWS_206_MIN_UNITS
    } else {
        let lower = clean.to_lowercase();
        clean.contains("(os error 7)") || lower.contains("argument list too long")
    }
}

const NO_OPEN_FILES: &str = "[成员没有启动]";

/// The line in a member's log when no file could be opened any more to start it.
pub(super) fn no_open_files_line(reason: &str) -> String {
    format!("\r\n\x1b[31m{NO_OPEN_FILES}\x1b[0m {reason}\r\n")
}

/// The reason given by [`no_open_files_line`]. Only believed when the CLI never
/// started: then nothing in the log is its own.
fn no_open_files(log: &str, started: bool) -> Option<String> {
    let clean = super::text::strip_csi(log);
    let (_, rest) = clean.rsplit_once(NO_OPEN_FILES).filter(|_| !started)?;
    rest.lines().next().map(|line| line.trim().to_string())
}

/// `isNonRetryableEnvFailure`: the reason. A command line that was too long is not read from the log; the
/// start says so itself ([`ReceiptMeta::too_long`]).
fn env_failure(code: i64, logs: &str, duration_ms: i64) -> Option<String> {
    let clean = super::text::strip_csi(logs);
    let lower = clean.to_lowercase();
    if clean.contains("[CLI 未安装]") {
        return Some("目标 CLI 工具尚未安装".into());
    }
    if clean.contains("[配置缺失]") {
        return Some("缺少有效 API Key 或服务商配置".into());
    }
    if lower.contains("database is not empty") {
        return Some("OpenCode 本地数据库状态异常 (Database is not empty)".into());
    }
    if lower.contains("command not found") || lower.contains("enoent") {
        return Some("找不到目标可执行命令或工作目录".into());
    }
    if lower.contains("eacces") || lower.contains("permission denied") {
        return Some("系统权限不足 (Permission Denied)".into());
    }
    if lower.contains("invalid api key") || lower.contains("authentication failed") || lower.contains("unauthorized") {
        return Some("模型 API 鉴权失败，请检查配置凭据".into());
    }
    let error_line = regex::Regex::new(r"(?i)\berror:\s+").expect("valid");
    if code != 0 && duration_ms < 3000 && (lower.contains("unexpected error") || error_line.is_match(&clean)) {
        let line =
            clean.lines().map(str::trim).find(|l| l.to_lowercase().contains("error") && !l.starts_with("尝试轮次") && !l.starts_with("$ "));
        return Some(
            line.map(|l| super::text::js_head(l, 120).to_string()).unwrap_or_else(|| format!("进程启动后快速异常退出 (code={code})")),
        );
    }
    None
}

/// What a member's log says about an account that had nothing left. Only Claude's own events count
/// (`claude_quota.rs`); of no other CLI is such a signal known.
fn quota_stop(agent: &str, log: &str) -> Option<QuotaStop> {
    if agent != "claude" {
        return None;
    }
    let mut parser = ClaudeStreamParser::default();
    parser.feed(log);
    parser.flush();
    parser.quota_stop().cloned()
}

/// `buildReworkReason` without the build-log compactor: `(summary, detail)`.
fn rework_reason(code: i64, logs: &str) -> (String, String) {
    let lower = logs.to_lowercase();
    let tail = js_tail(&super::text::strip_csi(logs), 1800).to_string();
    if lower.contains("api key") || lower.contains("unauthorized") || lower.contains("login") {
        let m = "目标 CLI 缺少有效的模型 API 认证凭据".to_string();
        return (m.clone(), m);
    }
    if lower.contains("enoent") || lower.contains("not found") {
        return ("目标文件或命令行依赖不存在".into(), tail);
    }
    (format!("子任务进程非正常退出 (exitCode={code})，需核验输出并重试"), tail)
}

pub struct ReceiptInput<'a> {
    pub thread: &'a Value,
    pub task: &'a Value,
    pub ctx: Option<&'a Context>,
    pub exit: &'a Exit,
    pub log: &'a str,
    pub aborted: bool,
    pub checkpoint: bool,
    pub started_at: i64,
    pub agent: &'a str,
    /// `currentThreadGoal`: the run's user goal.
    #[allow(dead_code)] // read by the full delivery check
    pub goal: &'a str,
    /// Files earlier passed attempts of the task delivered (`readback::prior_files`).
    #[allow(dead_code)] // read by the read-back
    pub prior: &'a [String],
    /// The answer text the live parser or an API worker kept (`runtime.assistantOutput`).
    pub assistant: &'a str,
}

/// Structured execution metadata carried from `worker.rs` into receipt generation without parsing
/// worker-controlled log text (security audit #17) and without breaking callers of `ReceiptInput`.
#[derive(Debug, Default)]
pub struct ReceiptMeta {
    /// Configured worker timeout in seconds (`<= 0` falls back to 600 s).
    pub timeout_s: i64,
    /// Present when exit confirmation expired (60 s) and the work tree was quarantined.
    pub abandoned: Option<super::exit_confirm::AbandonedInfo>,
    /// Present when containment setup failed before the CLI ever started (e.g. shim did not connect).
    pub setup_failed: Option<String>,
    /// UTF-16 length of the assembled worker prompt (`js_len`).
    pub prompt_chars: usize,
    /// Present when the Windows command-line pre-flight refused to spawn the worker CLI.
    pub too_long: Option<crate::process::cmdline::TooLong>,
    /// Present when the user's "go on" asks for work that was delivered before (`carry_on::kept`): leaving it as it is counts.
    pub kept: Option<super::carry_on::Kept>,
    /// The run works on the user's "go on": what a member had written when the user stopped it stays, and is named.
    pub going_on: bool,
    /// `refs/stash` tip captured before the worker ran (`None` when not checked or unavailable).
    pub stash_before: Option<Option<String>>,
}

/// `collectExecutionReceipt` with structured timeout, quarantine and containment-setup metadata.
pub async fn receipt_with(input: ReceiptInput<'_>, worktrees: &Worktrees, meta: ReceiptMeta) -> Value {
    let duration = (util::now_ms() - input.started_at).max(100);
    let excerpt = cleaner::extract(input.agent, input.log, input.assistant, 28_000);
    let tail = js_tail(input.log, 800).to_string();
    // Abandoned worktrees may still have live processes inside; never touch them with git
    // (`git add -N` / `git diff`) or enter file collection.
    if let Some(abandoned) = &meta.abandoned {
        let pid_suffix = if abandoned.pids.is_empty() {
            String::new()
        } else {
            let joined: Vec<String> = abandoned.pids.iter().map(u32::to_string).collect();
            format!("（存活 PID {}）", joined.join(", "))
        };
        let summary = if abandoned.quarantined {
            format!("退出未确认，工作区已隔离{pid_suffix}")
        } else {
            format!("退出未确认，工作区隔离失败（写入隔离清单失败）{pid_suffix}")
        };
        let mut r = json!({
            "status": "FAILED",
            "durationMs": duration,
            "filesChanged": 0,
            "additions": 0,
            "deletions": 0,
            "files": [],
            "summary": summary,
            "outputExcerpt": excerpt,
            "verifiedAt": util::now_ms(),
            "testOutput": tail,
        });
        if abandoned.quarantined {
            r["quarantine"] = json!({"path": abandoned.path, "reason": abandoned.reason, "pids": abandoned.pids});
        }
        return r;
    }
    let (collected, unread) = match input.ctx {
        Some(ctx) => collect_files(ctx, meta.stash_before.as_ref())
            .await
            .map_or_else(|silent| (Collected::Files(vec![]), Some(silent)), |c| (c, None)),
        None => (Collected::Files(vec![]), None),
    };
    let (files, drift) = match collected {
        Collected::Files(files) => (files, None),
        Collected::Drift(why) => (vec![], Some(why)),
    };
    let additions: i64 = files.iter().map(|f| f["additions"].as_i64().unwrap_or(0)).sum();
    let deletions: i64 = files.iter().map(|f| f["deletions"].as_i64().unwrap_or(0)).sum();
    // Security audit #17: trust only the kernel's structured timeout flag, never worker-controlled log text.
    let timed_out = input.exit.timed_out;
    let base = |status: &str, summary: String| {
        json!({"status": status, "durationMs": duration, "filesChanged": files.len(), "additions": additions, "deletions": deletions,
               "files": files, "summary": summary, "outputExcerpt": excerpt, "verifiedAt": util::now_ms()})
    };
    if let Some(reason) = meta.setup_failed.as_deref() {
        if let Some(ctx) = input.ctx {
            worktrees.cleanup(ctx).await;
        }
        let mut r = base("FAILED", reason.to_string());
        r["testOutput"] = json!(tail);
        return r;
    }
    if let Some(too_long) = meta.too_long {
        if let Some(ctx) = input.ctx {
            worktrees.cleanup(ctx).await;
        }
        let mut r = base("FAILED", prompt_too_long_message(meta.prompt_chars));
        r["failureCode"] = json!(PROMPT_TOO_LONG);
        r["testOutput"] = json!(format!("{}；提示词 {} 字", too_long.measured(), meta.prompt_chars));
        return r;
    }
    let Some(code) = input.exit.code else { return base("FAILED", "未取得执行器退出状态，结果未验收。".into()) };
    let attempt = input.thread["attempt"].as_i64().unwrap_or(1);
    let max = input.thread["maxAttempts"].as_i64().unwrap_or(3);
    let fatal = input.aborted || (code != 0 && !timed_out);
    if input.checkpoint && !input.aborted && code != 0 {
        if let Some(stop) = quota_stop(input.agent, input.log) {
            return base("FAILED", format!("{}未交付，已保留现场。", stop.words()));
        }
        return base("FAILED", format!("CLI 已退出（退出码 {code}），未交付，已保留现场。"));
    }
    if fatal
        && !input.aborted
        && let Some(reason) = env_failure(code, input.log, duration)
    {
        if let Some(ctx) = input.ctx {
            worktrees.cleanup(ctx).await;
        }
        let mut r = base("FAILED", format!("执行失败：{reason}（已快速熔断）"));
        r["testOutput"] = json!(tail);
        return r;
    }
    if fatal && !input.aborted && attempt < max {
        // Tried again all the same: another member may have ended by then.
        let (summary, detail) = match no_open_files(input.log, input.exit.started) {
            Some(reason) => (format!("第 {attempt} 次没能启动成员：{reason}"), tail),
            None => {
                let (summary, detail) = rework_reason(code, input.log);
                (format!("第 {attempt} 次执行未通过验收：{summary}"), detail)
            }
        };
        let mut r = base("NEEDS_REWORK", summary);
        r["testOutput"] = json!(detail);
        return r;
    }
    if fatal {
        match input.ctx {
            Some(ctx) if meta.going_on => worktrees.cleanup_untouched(ctx).await,
            Some(ctx) => worktrees.cleanup(ctx).await,
            None => {}
        }
        let (summary, detail) = if input.aborted {
            ("任务已被用户手动终止".to_string(), tail.clone())
        } else if let Some(reason) = no_open_files(input.log, input.exit.started) {
            (format!("成员没有启动（已尝试 {attempt}/{max} 次）：{reason}"), tail.clone())
        } else {
            let (s, d) = rework_reason(code, input.log);
            (format!("执行失败（已尝试 {attempt}/{max} 次）：{s}"), if d.is_empty() { tail.clone() } else { d })
        };
        let mut r = base("FAILED", summary);
        r["testOutput"] = json!(detail);
        return r;
    }
    // Security audit #17: read timeout seconds from structured worker config, never regex over worker log.
    let label = format!("{}s", if meta.timeout_s > 0 { meta.timeout_s } else { 600 });
    if let Some(why) = drift {
        let mut r = base("FAILED", why);
        r["testOutput"] = json!(tail);
        return r;
    }
    // Nothing is known about what was delivered: neither accepted nor sent back to the member, and the
    // folder stays as it is.
    if let Some(silent) = unread {
        let mut r = base(
            "FAILED",
            if timed_out {
                format!("执行达到 {label} 超时上限；结果未验收")
            } else {
                format!("{silent}，没能核对成员改了哪些文件；结果未验收，改动还留在它的工作目录里")
            },
        );
        r["testOutput"] = json!(tail);
        return r;
    }
    if let Some(kept) = meta.kept.filter(|_| files.is_empty() && !timed_out && quota_stop(input.agent, input.log).is_none()) {
        // Sent back for a change of any kind, it would be paid for again until it makes one that nobody needs.
        let mut r = base("PASSED", "成员正常结束，没有再改动文件，沿用之前的交付。".into());
        if kept.cut {
            r["unfinished"] = json!(super::carry_on::UNCHANGED);
        }
        r["testOutput"] = json!(tail);
        return r;
    }
    let mut check = delivery_check::check_task(&input, &files, &excerpt).await;
    if !timed_out
        && let Some(ctx) = input.ctx
        && let Err(error) = readback::readback(&input, ctx, &files).await
    {
        delivery_check::add_readback_failure(&mut check, &error);
    }
    let field = delivery_check::receipt_field(&check);
    let problem = check["summary"].as_str().unwrap_or_default();
    if check["passed"] != true || timed_out {
        let mut r = if timed_out {
            base("FAILED", format!("执行达到 {label} 超时上限；结果未验收"))
        } else if let Some(stop) = quota_stop(input.agent, input.log) {
            // Not sent back to the member: it would ask the same account again. Its folder is not cleared.
            base("FAILED", format!("{}交付核验未通过：{problem}", stop.words()))
        } else {
            base(if attempt < max { "NEEDS_REWORK" } else { "FAILED" }, format!("交付核验未通过：{problem}"))
        };
        r["testOutput"] = json!(problem);
        if let Some(field) = field {
            r["deliveryCheck"] = field;
        }
        return r;
    }
    let summary = if files.is_empty() {
        "已采集执行结果".to_string()
    } else {
        format!("已采集 {} 个文件变更 (+{additions} / -{deletions})，待批次验收", files.len())
    };
    // What it did deliver was paid for and goes on to the review. `unfinished` goes with it: the reviewer is
    // told, and nothing merges or writes it back but the user's click (`delivery::unfinished`).
    let unfinished = quota_stop(input.agent, input.log).map(|stop| stop.unfinished());
    let mut r = match unfinished {
        Some(why) => {
            let mut r = base("PASSED", format!("{summary}。{why}软件不会自己重做这个任务。"));
            r["unfinished"] = json!(why);
            r
        }
        None => base("PASSED", summary),
    };
    r["testOutput"] = json!(tail);
    if let Some(field) = field {
        r["deliveryCheck"] = field;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    type Env = Vec<(String, Option<String>)>;

    fn args_of(agent: &str, model: Option<&str>) -> (Vec<String>, Env) {
        cli_args(agent, "do it", "/w", Level::High, model)
    }

    fn env_of(pairs: &[(&str, &str)]) -> Env {
        pairs.iter().map(|(k, v)| (k.to_string(), Some(v.to_string()))).collect()
    }

    #[test]
    fn claude_arguments_follow_the_typescript_kernel() {
        let base = [
            "-p",
            "do it",
            "--effort",
            "high",
            "--permission-mode",
            "acceptEdits",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ];
        let (args, env) = args_of("claude", Some("m1"));
        assert_eq!(args, [&base[..], &["--model", "m1"]].concat());
        assert_eq!(env, env_of(&[("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")]));
        assert_eq!(args_of("claude", None).0, base);
        assert_eq!(cli_args("claude", "p", "/w", Level::Low, None).0[..4], ["-p", "p", "--effort", "low"]);
    }

    #[test]
    fn codex_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("codex", Some("m1"));
        assert_eq!(
            args,
            [
                "exec",
                "-c",
                "model_reasoning_effort=high",
                "--sandbox",
                "workspace-write",
                "--skip-git-repo-check",
                "--cd",
                "/w",
                "-m",
                "m1",
                "do it"
            ]
        );
        assert!(env.is_empty());
        assert_eq!(
            args_of("codex", None).0,
            ["exec", "-c", "model_reasoning_effort=high", "--sandbox", "workspace-write", "--skip-git-repo-check", "--cd", "/w", "do it"]
        );
    }

    #[test]
    fn opencode_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("opencode", Some("m1"));
        assert_eq!(args, ["run", "--format", "json", "-m", "m1", "do it"]);
        assert!(env.is_empty());
        assert_eq!(args_of("opencode", None).0, ["run", "--format", "json", "do it"]);
    }

    #[test]
    fn aider_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("aider", Some("m1"));
        assert_eq!(
            args,
            ["--yes", "--no-auto-commits", "--no-pretty", "--stream", "--no-show-model-warnings", "--model", "m1", "--message", "do it"]
        );
        assert!(env.is_empty());
        assert_eq!(
            args_of("aider", None).0,
            ["--yes", "--no-auto-commits", "--no-pretty", "--stream", "--no-show-model-warnings", "--message", "do it"]
        );
    }

    #[test]
    fn antigravity_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("antigravity", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "stream-json", "--effort", "high", "--add-dir", "/w", "--model", "m1"]);
        assert!(env.is_empty());
        assert_eq!(
            args_of("antigravity", None).0,
            ["-p", "do it", "--output-format", "stream-json", "--effort", "high", "--add-dir", "/w"]
        );
        assert_eq!(cli_args("antigravity", "p", "/w", Level::Medium, None).0[5], "medium");
    }

    #[test]
    fn grok_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("grok", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "streaming-json", "-m", "m1"]);
        assert_eq!(env, env_of(&[("GROK_DISABLE_AUTOUPDATER", "1")]));
        assert_eq!(args_of("grok", None).0, ["-p", "do it", "--output-format", "streaming-json"]);
    }

    #[test]
    fn cursor_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("cursor", Some("m1"));
        assert_eq!(
            args,
            ["-p", "--output-format", "stream-json", "--stream-partial-output", "--workspace", "/w", "--model", "m1", "do it"]
        );
        assert!(env.is_empty());
        assert_eq!(
            args_of("cursor", None).0,
            ["-p", "--output-format", "stream-json", "--stream-partial-output", "--workspace", "/w", "do it"]
        );
    }

    #[test]
    fn codebuddy_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("codebuddy", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "stream-json", "--model", "m1"]);
        assert!(env.is_empty());
        assert_eq!(args_of("codebuddy", None).0, ["-p", "do it", "--output-format", "stream-json"]);
    }

    #[test]
    fn gemini_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("gemini", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "stream-json", "-m", "m1"]);
        assert!(env.is_empty());
        assert_eq!(args_of("gemini", None).0, ["-p", "do it", "--output-format", "stream-json"]);
    }

    #[test]
    fn qwen_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("qwen", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "stream-json", "-m", "m1"]);
        assert!(env.is_empty());
        assert_eq!(args_of("qwen", None).0, ["-p", "do it", "--output-format", "stream-json"]);
    }

    #[test]
    fn kimi_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("kimi", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "stream-json", "-m", "m1"]);
        assert!(env.is_empty());
        assert_eq!(args_of("kimi", None).0, ["-p", "do it", "--output-format", "stream-json"]);
    }

    #[test]
    fn copilot_arguments_follow_the_typescript_kernel() {
        let (args, env) = args_of("copilot", Some("m1"));
        assert_eq!(args, ["-p", "do it", "--output-format", "json", "--no-ask-user", "--model", "m1"]);
        assert!(env.is_empty());
        assert_eq!(args_of("copilot", None).0, ["-p", "do it", "--output-format", "json", "--no-ask-user"]);
    }

    #[test]
    fn other_clis_get_the_prompt_alone_and_a_blank_model_is_no_model() {
        let (args, env) = args_of("someone-else", Some("m1"));
        assert_eq!(args, ["do it"]);
        assert!(env.is_empty());
        assert_eq!(args_of("gemini", Some("  ")).0, ["-p", "do it", "--output-format", "stream-json"]);
        assert_eq!(args_of("gemini", Some("")).0, ["-p", "do it", "--output-format", "stream-json"]);
        assert_eq!(args_of("copilot", Some(" m2 ")).0[5..], ["--model", "m2"]);
    }

    #[test]
    fn the_logged_flags_follow_the_typescript_kernel() {
        let shown = |agent: &str, model: Option<&str>| cli_preview(agent, Level::High, model);
        assert_eq!(shown("claude", Some("m1")), "--effort high --model m1");
        assert_eq!(shown("claude", None), "--effort high");
        assert_eq!(shown("codex", Some("m1")), "-c model_reasoning_effort=high -m m1");
        assert_eq!(shown("antigravity", Some("m1")), "--effort high --output-format stream-json --model m1");
        assert_eq!(shown("grok", Some("m1")), "--output-format streaming-json -m m1");
        assert_eq!(shown("copilot", None), "--output-format json");
        for agent in ["cursor", "codebuddy", "gemini", "qwen", "kimi"] {
            assert_eq!(shown(agent, Some("m1")), "--output-format stream-json --model m1");
        }
        assert_eq!(shown("aider", Some("m1")), "-m m1");
        assert_eq!(shown("opencode", None), "");
        assert_eq!(shown("gemini", Some("")), "--output-format stream-json");
    }

    #[test]
    fn the_prompt_carries_spec_targets_and_the_write_instruction() {
        let thread = json!({"title": "写入 a.ts", "executionSpec": "[执行单] a · implement", "targetFiles": ["a.ts"]});
        let task = json!({"role": "implement", "writeScope": ["a.ts"]});
        let p = prompt(&thread, &task, Level::Medium, "", false, &Default::default());
        assert!(p.starts_with(routing::DEFAULT_WORKER_DISPATCH_PREFACE));
        assert!(p.contains("\n\n---\n\n任务标题: 写入 a.ts\n\n目标文件: a.ts\n\n执行规范:\n[执行单] a · implement"));
        assert!(p.ends_with("无法执行则具体说明阻塞。"));
        assert!(!prompt(&thread, &task, Level::Low, "", false, &Default::default()).contains("[主控管理者派单指示]"));
    }

    #[test]
    fn failures_are_classified() {
        assert_eq!(env_failure(1, "bash: x: command not found", 5000), Some("找不到目标可执行命令或工作目录".into()));
        assert_eq!(env_failure(2, "Error: boom", 100), Some("Error: boom".into()));
        assert_eq!(env_failure(2, "slow failure", 10_000), None);
        assert_eq!(rework_reason(3, "please login").0, "目标 CLI 缺少有效的模型 API 认证凭据");
        assert_eq!(rework_reason(3, "x").0, "子任务进程非正常退出 (exitCode=3)，需核验输出并重试");
    }

    #[tokio::test]
    async fn forged_timeout_text_in_log_does_not_trigger_timeout() {
        // Security audit #17: worker prints "[超时保护] 子 CLI 执行超过 1 秒" in its output without timing out.
        let dir = crate::util::test_dir("receipt-forge-timeout");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t1", "title": "说明方案", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "design", "writeScope": []});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let forged_log = "\r\n\x1b[33m[超时保护]\x1b[0m 子 CLI 执行超过 1 秒，安全收尾当前输出。\r\n已经完成全部设计说明。";
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: forged_log,
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "说明方案",
                prior: &[],
                assistant: "已经完成全部设计说明。",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("PASSED"), "forged log text must not mark a normal run timed out: {rec}");
    }

    #[tokio::test]
    async fn real_timeout_uses_structured_seconds_even_with_forged_log_and_exit_zero() {
        // Security audit #17 & #19: structured timed_out=true wins over exit code 0 and ignores forged seconds in log.
        let dir = crate::util::test_dir("receipt-real-timeout");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t2", "title": "说明方案", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "design", "writeScope": []});
        let exit = Exit { code: Some(0), timed_out: true, started: true };
        let forged_log = "[超时保护] 子 CLI 执行超过 999 秒，安全收尾当前输出。\r\n已经完成全部设计说明。";
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: forged_log,
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "说明方案",
                prior: &[],
                assistant: "已经完成全部设计说明。",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 45, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("45s"), "expected 45s from structured timeout_s, got: {summary}");
        assert!(!summary.contains("999s"), "must not read forged seconds from log: {summary}");
    }

    #[tokio::test]
    async fn abandoned_exit_produces_failed_receipt_with_quarantine() {
        let dir = crate::util::test_dir("receipt-abandoned");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t3", "title": "写入", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "implement", "writeScope": ["a.ts"]});
        let exit = Exit { code: None, timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: "some output",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "写入",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta {
                timeout_s: 600,
                abandoned: Some(crate::orchestrator::exit_confirm::AbandonedInfo {
                    path: "/tmp/wt/t3".into(),
                    reason: "执行器退出后仍有进程存活".into(),
                    pids: vec![1234, 5678],
                    quarantined: true,
                }),
                setup_failed: None,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        assert!(rec["summary"].as_str().unwrap_or_default().contains("退出未确认，工作区已隔离"));
        assert!(rec["summary"].as_str().unwrap_or_default().contains("1234"));
        assert_eq!(rec["quarantine"]["path"], json!("/tmp/wt/t3"));
        assert_eq!(rec["quarantine"]["pids"], json!([1234, 5678]));
    }

    #[tokio::test]
    async fn abandoned_receipt_does_not_touch_quarantined_worktree_git_index() {
        let dir = crate::util::test_dir("receipt-abandoned-no-git");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(worktree::git(&repo, &["init"]).await.ok);
        assert!(worktree::git(&repo, &["config", "user.email", "test@example.com"]).await.ok);
        assert!(worktree::git(&repo, &["config", "user.name", "Test"]).await.ok);
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        assert!(worktree::git(&repo, &["add", "base.txt"]).await.ok);
        assert!(worktree::git(&repo, &["commit", "-m", "init"]).await.ok);
        // Create an untracked file in the worktree; `collect_files` would run `git add -N` on it.
        std::fs::write(repo.join("dirty.txt"), "untracked\n").unwrap();

        let ctx = Context {
            is_git_worktree: true,
            workspace_path: repo.clone(),
            execution_path: repo.clone(),
            branch_name: Some("agentoffice/t-ab".into()),
            ..Default::default()
        };
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t-ab", "title": "写入", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "implement", "writeScope": ["dirty.txt"]});
        let exit = Exit { code: None, timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "partial output",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "写入",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta {
                timeout_s: 600,
                abandoned: Some(crate::orchestrator::exit_confirm::AbandonedInfo {
                    path: repo.to_string_lossy().into_owned(),
                    reason: "执行器退出后仍有进程存活".into(),
                    pids: vec![4242],
                    quarantined: true,
                }),
                setup_failed: None,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        assert_eq!(rec["filesChanged"], json!(0));
        assert_eq!(rec["files"], json!([]));
        // Verify `git add -N` was never run: `dirty.txt` must still be untracked (`??`), not intent-to-add (` A`).
        let status = worktree::git(&repo, &["status", "--porcelain"]).await;
        assert!(status.ok);
        assert_eq!(status.stdout.trim(), "?? dirty.txt", "abandoned receipt must not modify git index: {}", status.stdout);
    }

    #[tokio::test]
    async fn abandoned_receipt_reports_quarantine_failure_honestly() {
        let dir = crate::util::test_dir("receipt-abandoned-qfail");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t4", "title": "写入", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "implement", "writeScope": ["a.ts"]});
        let exit = Exit { code: None, timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: "some output",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "写入",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta {
                timeout_s: 600,
                abandoned: Some(crate::orchestrator::exit_confirm::AbandonedInfo {
                    path: "/tmp/wt/t4".into(),
                    reason: "执行器退出后仍有进程存活".into(),
                    pids: vec![9999],
                    quarantined: false,
                }),
                setup_failed: None,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(!summary.contains("工作区已隔离"), "must not claim quarantined when quarantine() returned false: {summary}");
        assert!(summary.contains("工作区隔离失败"), "expected failure reason in summary: {summary}");
        assert!(summary.contains("9999"));
        assert!(rec.get("quarantine").is_none(), "must omit quarantine object when quarantine() failed: {rec}");
    }

    // TS: worker-timeout.test.ts — 收不到执行状态时不把未知退出当作成功
    #[tokio::test]
    async fn unknown_exit_code_without_abandon_is_failed_receipt() {
        let dir = crate::util::test_dir("receipt-unknown-exit");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t-unk", "title": "说明方案", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "design", "writeScope": []});
        let exit = Exit { code: None, timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: "partial output",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "说明方案",
                prior: &[],
                assistant: "已经完成全部设计说明。",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, abandoned: None, setup_failed: None, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("未取得执行器退出状态"), "unexpected summary: {summary}");
    }

    // TS: worker-timeout.test.ts — 用户终止同样等进程组真实退出后才释放工位
    #[tokio::test]
    async fn user_abort_exit_produces_failed_receipt_with_manual_abort_summary() {
        let dir = crate::util::test_dir("receipt-user-abort");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t-abort", "title": "说明方案", "attempt": 1, "maxAttempts": 3});
        let task = json!({"role": "design", "writeScope": []});
        let exit = Exit { code: Some(143), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: "aborted output",
                aborted: true,
                checkpoint: false,
                started_at: util::now_ms() - 500,
                agent: "claude",
                goal: "说明方案",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, abandoned: None, setup_failed: None, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("用户手动终止"), "unexpected summary: {summary}");
    }

    #[tokio::test]
    async fn too_long_receipt_is_failed_with_code_and_plain_words() {
        let dir = crate::util::test_dir("receipt-too-long");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t-long", "title": "大任务", "attempt": 1, "maxAttempts": 6});
        let task = json!({"role": "implement", "writeScope": []});
        let exit = Exit { code: Some(1), timed_out: false, started: false };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: "",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "claude",
                goal: "大任务",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta {
                timeout_s: 600,
                prompt_chars: 40_000,
                too_long: Some(crate::process::cmdline::TooLong { units: 40_250, limit: 32_000 }),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"));
        assert_eq!(rec["failureCode"], json!(PROMPT_TOO_LONG));
        let summary = rec["summary"].as_str().unwrap_or_default();
        let test_output = rec["testOutput"].as_str().unwrap_or_default();
        assert_eq!(summary, prompt_too_long_message(40_000));
        for forbidden in ["os error", "CreateProcessW", "206"] {
            assert!(!summary.contains(forbidden), "summary must not contain {forbidden}: {summary}");
            assert!(!test_output.contains(forbidden), "testOutput must not contain {forbidden}: {test_output}");
        }
    }

    #[test]
    fn spawn_too_long_reads_the_error_of_a_start() {
        let win_log_owned = format!(
            "\x1b[31m[执行异常]\x1b[0m CreateProcessW `{}` in cwd `x` failed: 文件名或扩展名太长。 (os error 206)",
            "a".repeat(20_000)
        );
        let win_log = win_log_owned.as_str();
        let unix_e2big = "无法启动进程: Argument list too long (os error 7)";
        let unix_text = "spawn failed: Argument list too long";

        // Direct pure checks across both OS branches on every platform.
        assert!(spawn_too_long(win_log, true));
        assert!(!spawn_too_long(unix_e2big, true), "Windows must not treat os error 7 as PROMPT_TOO_LONG");
        assert!(spawn_too_long(unix_e2big, false));
        assert!(spawn_too_long(unix_text, false));
        assert!(!spawn_too_long(win_log, false));
    }

    /// A log of 16 000 units and more with a refusal in it: a path that was too long, or a program that
    /// printed the words. Only the marker of the start itself makes it "the prompt was too long".
    #[tokio::test]
    async fn only_the_marker_of_the_start_says_the_prompt_was_too_long() {
        let dir = crate::util::test_dir("receipt-too-long-marker");
        let worktrees = Worktrees::new(&dir);
        let thread = json!({"id": "t-os206", "title": "大任务", "attempt": 3, "maxAttempts": 3});
        let task = json!({"role": "implement", "writeScope": []});
        let printed = "一行输出\n".repeat(4_000);
        let logs = [
            format!("{printed}无法启动进程: CreateProcessW `C:\\long\\path.exe` in cwd `x` failed: 文件名或扩展名太长。 (os error 206)"),
            format!("{printed}无法启动进程: Argument list too long (os error 7)"),
        ];
        for log in &logs {
            for started in [false, true] {
                for too_long in [None, Some(crate::process::cmdline::TooLong { units: 0, limit: 0 })] {
                    let exit = Exit { code: Some(1), timed_out: false, started };
                    let input = ReceiptInput {
                        thread: &thread,
                        task: &task,
                        ctx: None,
                        exit: &exit,
                        log,
                        aborted: false,
                        checkpoint: false,
                        started_at: util::now_ms() - 100,
                        agent: "claude",
                        goal: "大任务",
                        prior: &[],
                        assistant: "",
                    };
                    let meta = ReceiptMeta { timeout_s: 600, prompt_chars: 20_000, too_long, ..Default::default() };
                    let rec = receipt_with(input, &worktrees, meta).await;
                    assert_eq!(rec["status"], "FAILED", "{rec}");
                    if too_long.is_some() {
                        assert_eq!(rec["failureCode"], json!(PROMPT_TOO_LONG));
                        assert_eq!(rec["summary"], json!(prompt_too_long_message(20_000)));
                        assert_eq!(rec["testOutput"], "系统拒绝启动：命令行太长；提示词 20000 字");
                    } else {
                        assert!(rec.get("failureCode").is_none(), "started={started}: {rec}");
                        assert!(!rec["summary"].as_str().unwrap().contains("说明太长"), "started={started}: {rec}");
                    }
                }
            }
        }
    }

    /// No file could be opened to start the member: the receipt says that, not that its work was poor.
    #[tokio::test]
    async fn a_member_that_got_no_open_file_is_not_said_to_have_failed_its_task() {
        let dir = crate::util::test_dir("receipt-open-files");
        let worktrees = Worktrees::new(&dir);
        let task = json!({"role": "implement", "writeScope": []});
        let log = no_open_files_line("打开的文件到了上限（256 个）。请再重试。");
        let receipt = async |attempt: i64, started: bool| {
            let thread = json!({"id": "t-files", "title": "任务", "attempt": attempt, "maxAttempts": 3});
            let exit = Exit { code: Some(1), timed_out: false, started };
            let input = ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: None,
                exit: &exit,
                log: &log,
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "claude",
                goal: "任务",
                prior: &[],
                assistant: "",
            };
            let rec = receipt_with(input, &worktrees, ReceiptMeta { timeout_s: 600, ..Default::default() }).await;
            (rec["status"].as_str().unwrap().to_string(), rec["summary"].as_str().unwrap().to_string())
        };
        let (status, summary) = receipt(1, false).await;
        assert_eq!(status, "NEEDS_REWORK", "tried again as before");
        assert_eq!(summary, "第 1 次没能启动成员：打开的文件到了上限（256 个）。请再重试。");
        let (status, summary) = receipt(3, false).await;
        assert_eq!(status, "FAILED");
        assert_eq!(summary, "成员没有启动（已尝试 3/3 次）：打开的文件到了上限（256 个）。请再重试。");
        // A member that ran may print the same line; then it is only its output.
        let (_, summary) = receipt(1, true).await;
        assert!(summary.starts_with("第 1 次执行未通过验收"), "{summary}");
    }

    async fn run_git_ok(dir: &std::path::Path, args: &[&str]) -> String {
        let out = crate::worktree::git(dir, args).await;
        assert!(out.ok, "git {args:?} failed: {}", out.stderr);
        out.stdout.trim().to_string()
    }

    async fn setup_member_worktree(tag: &str) -> (crate::util::TestDir, crate::util::TestDir, Context, String) {
        let ws = crate::util::test_dir(&format!("{tag}-ws"));
        run_git_ok(&ws, &["init", "-b", "main"]).await;
        run_git_ok(&ws, &["config", "user.name", "Test"]).await;
        run_git_ok(&ws, &["config", "user.email", "test@example.invalid"]).await;
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/a.txt"), "init\n").unwrap();
        run_git_ok(&ws, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ws, &["commit", "-m", "init"]).await;
        std::fs::write(ws.join("src/a.txt"), "second\n").unwrap();
        run_git_ok(&ws, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ws, &["commit", "-m", "second"]).await;
        let base = run_git_ok(&ws, &["rev-parse", "HEAD"]).await;
        let wt_root = crate::util::test_dir(&format!("{tag}-wt"));
        let wt_path = wt_root.join("worktrees").join("s1").join("t1");
        let branch = format!("agentoffice/{tag}");
        run_git_ok(&ws, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]).await;
        let ctx = Context {
            is_git_worktree: true,
            workspace_path: ws.to_path_buf(),
            execution_path: wt_path,
            branch_name: Some(branch),
            base_commit: Some(base.clone()),
            shared_links: vec![],
            setup_notes: vec![],
        };
        (ws, wt_root, ctx, base)
    }

    #[tokio::test]
    async fn member_self_commit_is_collected_and_passes_receipt() {
        let (_ws, wt_root, ctx, _base) = setup_member_worktree("self-commit-ok").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "updated by member\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "member self commit"]).await;
        let worktrees = Worktrees::new(&wt_root);
        let thread = json!({"id": "th-self-ok", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt"]});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "done",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "codex",
                goal: "修改 a.txt",
                prior: &[],
                assistant: "已修改 src/a.txt",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("PASSED"), "member self-commit must pass receipt: {rec}");
        assert_eq!(rec["filesChanged"], json!(1), "must collect committed file change: {rec}");
        assert_eq!(rec["files"][0]["path"], json!("src/a.txt"));
        let diff = rec["files"][0]["diff"].as_str().unwrap_or_default();
        assert!(diff.contains("+updated by member"), "receipt diff must include member's self-committed patch: {rec}");
    }

    #[tokio::test]
    async fn member_self_commit_empty_diff_is_still_refused() {
        let (_ws, wt_root, ctx, _base) = setup_member_worktree("self-commit-empty").await;
        run_git_ok(&ctx.execution_path, &["commit", "--allow-empty", "-m", "empty commit"]).await;
        let worktrees = Worktrees::new(&wt_root);
        let thread = json!({"id": "th-self-empty", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt"]});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "done",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "codex",
                goal: "修改 a.txt",
                prior: &[],
                assistant: "已完成",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_ne!(rec["status"], json!("PASSED"), "empty self-commit must still be refused: {rec}");
    }

    #[tokio::test]
    async fn member_self_commit_out_of_scope_is_still_refused() {
        let (_ws, wt_root, ctx, _base) = setup_member_worktree("self-commit-oos").await;
        std::fs::write(ctx.execution_path.join("outside.txt"), "unauthorized\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "outside.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "out of scope commit"]).await;
        let worktrees = Worktrees::new(&wt_root);
        let thread = json!({"id": "th-self-oos", "title": "修改 src", "attempt": 1, "maxAttempts": 6});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": []});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "done",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "codex",
                goal: "修改 src",
                prior: &[],
                assistant: "已完成",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_ne!(rec["status"], json!("PASSED"), "out-of-scope self-commit must still be refused: {rec}");
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("outside.txt") && summary.contains("超出本次授权写入范围"), "must name out-of-scope file: {summary}");
    }

    #[tokio::test]
    async fn member_switched_branch_fails_without_rework_and_keeps_worktree() {
        let (_ws, wt_root, ctx, _base) = setup_member_worktree("switch-branch").await;
        run_git_ok(&ctx.execution_path, &["checkout", "-b", "member-own-branch"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "on another branch\n").unwrap();
        let worktrees = Worktrees::new(&wt_root);
        let thread = json!({"id": "th-switch", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt"]});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "done",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "codex",
                goal: "修改 a.txt",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"), "switched branch must fail without rework: {rec}");
        assert!(ctx.execution_path.is_dir(), "worktree must be kept intact");
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("member-own-branch"), "must name current branch: {summary}");
        assert!(summary.contains(&ctx.execution_path.to_string_lossy().to_string()), "must name worktree path: {summary}");
    }

    #[tokio::test]
    async fn member_rewrote_history_fails_without_rework_and_keeps_worktree() {
        let (_ws, wt_root, ctx, _base) = setup_member_worktree("rewrite-hist").await;
        // Reset back one commit so base_commit is no longer an ancestor of HEAD.
        run_git_ok(&ctx.execution_path, &["reset", "--hard", "HEAD~1"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "rewritten\n").unwrap();
        let worktrees = Worktrees::new(&wt_root);
        let thread = json!({"id": "th-rewrite", "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
        let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt"]});
        let exit = Exit { code: Some(0), timed_out: false, started: true };
        let rec = receipt_with(
            ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(&ctx),
                exit: &exit,
                log: "done",
                aborted: false,
                checkpoint: false,
                started_at: util::now_ms() - 100,
                agent: "codex",
                goal: "修改 a.txt",
                prior: &[],
                assistant: "",
            },
            &worktrees,
            ReceiptMeta { timeout_s: 600, ..Default::default() },
        )
        .await;
        assert_eq!(rec["status"], json!("FAILED"), "rewritten history must fail without rework: {rec}");
        assert!(ctx.execution_path.is_dir(), "worktree must be kept intact");
        let summary = rec["summary"].as_str().unwrap_or_default();
        assert!(summary.contains("改写了提交历史"), "must explain rewritten history: {summary}");
        assert!(summary.contains(&ctx.execution_path.to_string_lossy().to_string()), "must name worktree path: {summary}");
    }

    #[tokio::test]
    async fn cleanup_preserving_pins_member_commit_and_drop_cleans_it() {
        let (ws, wt_root, ctx, _base) = setup_member_worktree("preserve-commit").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "pinned commit\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "member commit to pin"]).await;
        let commit_sha = run_git_ok(&ctx.execution_path, &["rev-parse", "HEAD"]).await;
        let worktrees = Worktrees::new(&wt_root);
        worktrees.cleanup_preserving(&ctx, "run-pin-1", "att-pin-1").await;
        assert!(!ctx.execution_path.exists(), "worktree should be removed");
        let branch = ctx.branch_name.as_deref().unwrap();
        let answers = Answers::never_reused();
        assert_eq!(answers.tip(&ws, &format!("refs/heads/{branch}")).await.unwrap(), None, "member branch deleted");
        let kept = crate::worktree::kept_ref_name("run-pin-1", "att-pin-1");
        assert_eq!(answers.tip(&ws, &kept).await.unwrap().as_deref(), Some(commit_sha.as_str()), "commit must stay pinned");
        crate::worktree::drop_kept_refs(&ws, "run-pin-1").await;
        assert_eq!(answers.tip(&ws, &kept).await.unwrap(), None, "kept ref cleaned when run finishes");
    }
}
