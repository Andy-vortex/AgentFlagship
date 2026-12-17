//! Drafting a plan (`buildPlanDraft`, `buildSupervisorPlanningPromptParts`,
//! `buildDeterministicPlanDraft` and the tool-free branch of `tryRunCliPlanner` of
//! ops-planning.ts). The supervisor CLI runs through the process layer with every tool, MCP server,
//! hook and slash command switched off; its stream-json answer is parsed as it arrives.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::budget::{Budget, Planned, Probe, TotalLimitReached};
use super::claude_stream::{ClaudeStreamParser, planning_model, read_planning_result};
use super::complexity::Assessment;
use super::graph::{self, GraphOptions};
use super::intent::{self, alias};
use super::plan_json::{self, Draft};
use super::routing::DEFAULT_SUPERVISOR_SYSTEM_PROMPT;
use super::text::{js_head, js_trim};
use crate::process::{self, Env, Output, Spec};

/// Live output of a planner run.
#[derive(Debug)]
pub enum Stream {
    /// Text for the supervisor terminal.
    Terminal(String),
    /// New text of the planner's answer.
    Answer(String),
}

pub struct PlanInput {
    pub workspace: String,
    pub supervisor_id: String,
    pub goal: String,
    pub attachments: Vec<Value>,
    pub memories: Vec<Value>,
    pub agents: Vec<Value>,
    pub feedback: Vec<String>,
    pub assessment: Assessment,
    pub supervisor_route: Option<Value>,
    pub worker_preview: Option<Value>,
    pub policy: Value,
    /// The API planner's provider and model, when the route or the supervisor is an API agent
    /// with a configured provider (`api_model::planner_target`).
    pub api: Option<super::api_model::ApiTarget>,
}

/// `findAgentByIdOrName`.
pub fn find_agent<'a>(agents: &'a [Value], id_or_name: &str) -> Option<&'a Value> {
    let lower = id_or_name.to_lowercase();
    let compact: String = lower.split_whitespace().collect();
    let canonical = alias(&compact).or_else(|| alias(&lower));
    let low = |v: &Value| v.as_str().unwrap_or_default().to_lowercase();
    agents.iter().find(|a| {
        let id = low(&a["id"]);
        id == lower || canonical.is_some_and(|c| id == c) || low(&a["name"]) == lower || low(&a["displayName"]) == lower
    })
}

/// `selectCandidateWorkers`.
pub fn candidate_workers(agents: &[Value], supervisor: &str) -> Vec<Value> {
    let installed: Vec<Value> = agents.iter().filter(|a| a["installed"] == true).cloned().collect();
    if !installed.is_empty() {
        let others: Vec<Value> = installed.iter().filter(|a| a["id"] != supervisor).cloned().collect();
        return if others.is_empty() { installed } else { others };
    }
    match agents.iter().find(|a| a["id"] == supervisor) {
        Some(sup) => vec![sup.clone()],
        None => agents.iter().take(2).cloned().collect(),
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// `buildSupervisorPlanningPromptParts(...).prompt`. Skills, the project blueprint, the repo map and
/// the session memory block are not built by the Rust kernel yet, so those sections are empty.
pub fn planning_prompt(input: &PlanInput, workers: &[Value]) -> String {
    let attachments = if input.attachments.is_empty() {
        String::new()
    } else {
        let mut lines = vec!["[附件资料摘要（仅供规划；不能调用工具读取附件路径）]".to_string()];
        for a in &input.attachments {
            let preview = a["previewText"].as_str().filter(|p| !p.is_empty());
            let tail = preview.map_or_else(|| "：未提供文本摘要".to_string(), |p| format!("：{}", js_head(p, 2500)));
            lines.push(format!("- {} ({}){tail}", s(a, "originalName"), s(a, "kind")));
        }
        lines.join("\n")
    };
    let memory = if input.memories.is_empty() {
        "暂无历史项目记忆".to_string()
    } else {
        input.memories.iter().take(5).map(|m| format!("- {}", s(m, "ruleSummary"))).collect::<Vec<_>>().join("\n")
    };
    let worker_list = workers
        .iter()
        .map(|w| format!("- {} ({}, {})", s(w, "id"), s(w, "displayName"), w["roleTag"].as_str().unwrap_or(s(w, "kind"))))
        .collect::<Vec<_>>()
        .join("\n");
    let feedback = if input.feedback.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = input.feedback.iter().enumerate().map(|(i, f)| format!("{}. {f}", i + 1)).collect();
        format!("[用户修改意见历史]\n{}", items.join("\n"))
    };
    let persona =
        input.policy["supervisorSystemPrompt"].as_str().map(js_trim).filter(|p| !p.is_empty()).unwrap_or(DEFAULT_SUPERVISOR_SYSTEM_PROMPT);
    let route_model = input.supervisor_route.as_ref().and_then(|r| r["modelId"].as_str()).filter(|m| !m.is_empty()).unwrap_or("旗舰模型");
    let static_prefix = [
        format!("[皇冠主控管理者人设]\n{persona}"),
        format!("你正在为工作区 {} 制定《技术执行与任务拆解方案书》。", input.workspace),
        format!("[分层成本调度规范]\n主控当前使用最强思考模型（{route_model}）。请务必先把系统设计、数据流边界、目标文件清单与完整执行规范拆解清楚，再分派给下游低成本子 Agent 直接落地代码。"),
        format!("[项目长期记忆]\n{memory}"),
        format!("[可派发成员清单]\n{worker_list}"),
    ]
    .join("\n\n");
    let preview = input
        .worker_preview
        .as_ref()
        .map(|p| format!("[本轮下游经济模型预览] {} ({})", s(p, "agentName"), s(p, "modelId")))
        .unwrap_or_default();
    let dynamic: Vec<String> = [preview, feedback, format!("[用户目标]\n{}", input.goal), attachments, OUTPUT_RULES.to_string()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    format!("{static_prefix}\n\n---\n\n{}", dynamic.join("\n\n"))
}

const OUTPUT_RULES: &str = r###"当前只读规划，不调用工具，不写入文件，不启动子 Agent；下方内容是待确认的编排蓝图。
请严格返回一个 JSON 对象（不要额外解释）。每项 ID 唯一；dependsOn 只引用同一方案中的任务 ID，且不得成环。
角色为 design / implement / verify / docs。独立任务的 writeScope 不得重叠；路径必须是工作区内相对路径（不含通配符或 ..）；实现与文档任务需声明非空写入范围。
先设计再实施，独立验收须依赖对应实施任务且 writeScope 为 []。acceptanceCriteria 必须具体且可验证。
如果目标无文件修改，可使用 design 或 verify 并声明空 writeScope。每阶段最多 12 项，超出时仍请按依赖完整列出所有任务（最多 120 项），系统将分阶段请求确认：
{
  "planMarkdown": "## 本轮目标与拆解\n仅围绕当前 [用户目标] 给出 3~6 行核心思路与拆解要点（禁止罗列历史已完成任务、历史项目经验记忆、工作区路径或模型路由元信息）",
  "proposedTasks": [
    {
      "agentId": "成员id",
      "title": "子任务标题",
      "id": "implement_settings",
      "role": "implement",
      "dependsOn": [],
      "executionSpec": "详细执行规范（明确输入/产出、边界与不要修改的范围）",
      "targetFiles": ["path/to/file"],
      "writeScope": ["path/to/file"],
      "acceptanceCriteria": ["一个可验证的完成条件"],
      "expectedArtifacts": ["一个预期交付产物（可选）"]
    }
  ]
}"###;

/// `buildDeterministicPlanDraft`: the local template plan for light requests.
pub fn template_draft(input: &PlanInput, workers: &[Value]) -> Result<Draft, String> {
    let primary = match &input.worker_preview {
        Some(p) => json!({"id": p["agentId"], "displayName": p["agentName"]}),
        None => workers.first().cloned().unwrap_or_else(|| json!({"id": input.supervisor_id, "displayName": input.supervisor_id})),
    };
    let secondary = workers.iter().find(|w| w["id"] != primary["id"]).cloned().unwrap_or_else(|| primary.clone());
    let mut source = vec![input.goal.clone()];
    source.extend(input.attachments.iter().map(|a| s(a, "previewText").to_string()));
    let files = intent::file_paths(&source.join("\n"));
    let notes: Vec<String> = input
        .attachments
        .iter()
        .map(|a| {
            let preview = a["previewText"].as_str().filter(|p| !p.is_empty()).map(|p| {
                let head = js_head(p, 180);
                let folded = regex_newlines(head);
                format!("\n  > 摘录：{folded}…")
            });
            let kb = a["size"].as_f64().unwrap_or(0.0) / 1024.0;
            format!(
                "- `{}` ({}, {:.1} KB · `{}`){}",
                s(a, "originalName"),
                s(a, "kind"),
                kb,
                s(a, "localPath"),
                preview.unwrap_or_default()
            )
        })
        .collect();
    let revised = !input.feedback.is_empty();
    let revision = input.feedback.last().map(|f| format!("\n\n### 修订补充要求\n{f}")).unwrap_or_default();
    let split = intent::should_split_verification(&input.goal, input.attachments.len(), files.len());
    let goal = &input.goal;
    let mut first = serde_json::Map::new();
    first.insert("id".into(), json!("task_1"));
    first.insert("dependsOn".into(), json!([]));
    first.insert("role".into(), json!("implement"));
    if !files.is_empty() {
        first.insert("writeScope".into(), json!(files.iter().take(4).collect::<Vec<_>>()));
    }
    first.insert("acceptanceCriteria".into(), json!(["满足本轮用户目标并提供可复核的结果。"]));
    first.insert("agentId".into(), primary["id"].clone());
    first.insert("agentName".into(), primary["displayName"].clone());
    let title = if split {
        format!("核心实现：{}", js_head(goal, 38))
    } else {
        let t = js_head(js_trim(goal), 46);
        if t.is_empty() { "指令执行".to_string() } else { t.to_string() }
    };
    first.insert("title".into(), json!(title));
    let spec = if split {
        format!("基于目标需求「{goal}」在工作区 {} 落地核心代码实现。{revision}", input.workspace)
    } else {
        format!("请直接响应用户指令「{goal}」，并输出清晰、完整的结果反馈（若无明确代码改动要求则无需扫描或修改无关文件）。{revision}")
    };
    first.insert("executionSpec".into(), json!(spec));
    first.insert("targetFiles".into(), json!(files.iter().take(4).collect::<Vec<_>>()));
    first.insert("estimatedOrder".into(), json!(1));
    let mut tasks = vec![Value::Object(first)];
    if split {
        tasks.push(json!({
            "id": "task_2", "dependsOn": ["task_1"], "role": "verify", "writeScope": [],
            "acceptanceCriteria": ["提供实际运行的检查命令与结果，记录发现的问题。"],
            "agentId": secondary["id"], "agentName": secondary["displayName"], "title": "类型检查、边界验证与变更核验",
            "executionSpec": format!("在核心实现通过后，对改动执行静态类型检查、异常边界核验与 Diff 验收；不修改工作区文件。{revision}"),
            "targetFiles": files.iter().take(2).collect::<Vec<_>>(), "estimatedOrder": 2,
        }));
    }
    let mut md = vec![
        format!("## 本轮目标与拆解{}", if revised { format!("（修订版 #{}）", input.feedback.len()) } else { String::new() }),
        format!("- **当前任务**：{goal}"),
    ];
    if !notes.is_empty() {
        md.push(format!("### 附件上下文\n{}", notes.join("\n")));
    }
    if revised {
        let lines: Vec<String> = input.feedback.iter().enumerate().map(|(i, f)| format!("- 修订轮次 #{}：{f}", i + 1)).collect();
        md.push(format!("### 修订反馈\n{}", lines.join("\n")));
    }
    let list: Vec<String> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let targets: Vec<&str> = t["targetFiles"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let files = if targets.is_empty() { String::new() } else { format!("(目标文件: `{}`)", targets.join("`, `")) };
            format!("{}. **{}** → 委派 `{}` {files}", i + 1, s(t, "title"), s(t, "agentName"))
        })
        .collect();
    md.push(format!("### 拟派发子任务清单\n{}", list.join("\n")));
    let tasks = graph::validate(&tasks, GraphOptions::default()).map_err(str::to_string)?;
    Ok(Draft { plan_markdown: md.join("\n\n"), proposed_tasks: tasks, remaining_stages: None, graph_version: None })
}

fn regex_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_break = false;
    for ch in text.chars() {
        if ch == '\n' {
            if !in_break {
                out.push(' ');
            }
            in_break = true;
        } else {
            in_break = false;
            out.push(ch);
        }
    }
    out
}

/// Model and failure reason of the running planner, as the budget records them.
#[derive(Default)]
struct CliProbe {
    model: Mutex<String>,
    failure: Mutex<String>,
}

impl Probe for CliProbe {
    fn model(&self) -> String {
        self.model.lock().map(|m| m.clone()).unwrap_or_default()
    }
    fn failure(&self) -> String {
        self.failure.lock().map(|f| f.clone()).unwrap_or_default()
    }
}

/// Stops the child when a planner run is dropped (cancelled or past its time).
struct StopOnDrop(process::Running);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if self.0.finished().is_none() {
            let running = self.0.clone();
            tokio::spawn(async move {
                running.stop().await;
            });
        }
    }
}

/// Upper bound on one planning request's standard output. The TypeScript planner keeps the whole
/// stream in memory with no bound; the Rust kernel stops the CLI and fails the request past this.
pub const MAX_PLANNER_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const PLANNER_OVERFLOW: &str = "规划输出超过 16 MiB 上限，已停止该次规划。";

/// The CLI a planning request runs.
struct Cli<'a> {
    executable: &'a str,
    cwd: &'a str,
    level: &'a str,
    model: Option<&'a str>,
    /// `--system-prompt` (the batch review); the prompt then goes through standard input.
    system: Option<&'a str>,
}

/// One tool-free Claude CLI planning request. `Err` holds the reason in the planner's words.
async fn run_claude(cli: Cli<'_>, prompt: &str, limit: Duration, out: &mpsc::Sender<Stream>, probe: &CliProbe) -> Result<String, String> {
    let Cli { executable, cwd, level, model, system } = cli;
    let via_stdin = system.is_some() || prompt.starts_with('-') || prompt.len() > 16_384;
    let mut args: Vec<String> = vec!["-p".into()];
    if !via_stdin {
        args.push(prompt.into());
    }
    args.extend(["--effort", level, "--output-format", "stream-json", "--verbose", "--include-partial-messages"].map(String::from));
    if let Some(model) = model {
        args.extend(["--model".to_string(), model.to_string()]);
    }
    if let Some(system) = system {
        args.extend(["--system-prompt".to_string(), system.to_string()]);
    }
    args.extend(
        [
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
            "--permission-mode",
            "plan",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--setting-sources",
            "user",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]
        .map(String::from),
    );
    let (stdout_tx, mut stdout_rx) = mpsc::channel::<String>(64);
    let (stderr_tx, mut stderr_rx) = mpsc::channel::<String>(16);
    let env = vec![
        ("AGENT_OFFICE_ROLE".to_string(), Some("supervisor".to_string())),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(), Some("1".to_string())),
    ];
    let mut spec = Spec::new(executable, args)
        .cwd(cwd)
        .env(Env::Worker(env))
        .time_limit(limit)
        .output(Output::Channels { stdout: stdout_tx, stderr: stderr_tx });
    if via_stdin {
        spec = spec.with_stdin();
    }
    let start_failure = "Claude CLI 启动失败，请检查程序路径和运行权限。";
    let running = process::spawn(spec).map_err(|_| start_failure.to_string())?;
    let guard = StopOnDrop(running.clone());
    if via_stdin {
        running.write(prompt.as_bytes()).await;
        running.close_input().await;
    }
    let mut parser = ClaudeStreamParser::default();
    let (mut raw, mut model_warning) = (String::new(), false);
    let (mut stdout_open, mut stderr_open) = (true, true);
    while stdout_open || stderr_open {
        tokio::select! {
            chunk = stdout_rx.recv(), if stdout_open => match chunk {
                Some(chunk) => {
                    if raw.len() + chunk.len() > MAX_PLANNER_STDOUT_BYTES {
                        running.stop().await;
                        drop(guard);
                        return Err(PLANNER_OVERFLOW.into());
                    }
                    raw.push_str(&chunk);
                    let feed = parser.feed(&chunk);
                    if !feed.terminal.is_empty() {
                        let _ = out.send(Stream::Terminal(feed.terminal)).await;
                    }
                    if !feed.delta.is_empty() {
                        let _ = out.send(Stream::Answer(feed.delta)).await;
                    }
                }
                None => stdout_open = false,
            },
            chunk = stderr_rx.recv(), if stderr_open => match chunk {
                Some(chunk) => model_warning |= chunk.to_lowercase().contains("unrecognized_model") || chunk.to_lowercase().contains("invalid model"),
                None => stderr_open = false,
            },
        }
    }
    let finished = running.wait().await;
    drop(guard);
    if finished.timed_out {
        return Err("规划超时，已丢弃未完成的输出。".into());
    }
    let flushed = parser.flush();
    if !flushed.terminal.is_empty() {
        let _ = out.send(Stream::Terminal(flushed.terminal)).await;
    }
    if !flushed.delta.is_empty() {
        let _ = out.send(Stream::Answer(flushed.delta)).await;
    }
    let outcome = read_planning_result(&raw, finished.code, false, false, model_warning);
    if let Some(model) = outcome.model
        && let Ok(mut m) = probe.model.lock()
    {
        *m = model;
    }
    match (outcome.text, outcome.error) {
        (_, Some(error)) => Err(error),
        (Some(text), None) if finished.code == Some(0) => Ok(text),
        _ => Err("Claude CLI 未返回完整的成功结果。".into()),
    }
}

/// The batch review through the tool-free Claude CLI (`getBatchReviewModel`): the system prompt
/// as an argument, the review input on standard input, an empty scratch folder as working folder
/// so neither the candidate nor project instructions become context.
pub async fn review_call(executable: &str, model: Option<&str>, system: &str, prompt: &str, limit: Duration) -> Result<String, String> {
    let cwd = std::env::temp_dir().join(format!("agentflagship-review-{}", crate::util::uuid_prefix(12)));
    std::fs::create_dir(&cwd).map_err(|_| "无法创建复核临时目录".to_string())?;
    let (out, mut rx) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let probe = CliProbe::default();
    let model = planning_model(model);
    let cli = Cli { executable, cwd: &cwd.to_string_lossy(), level: "high", model: model.as_deref(), system: Some(system) };
    let result = run_claude(cli, prompt, limit, &out, &probe).await;
    drop(out);
    let _ = drain.await;
    let _ = std::fs::remove_dir_all(&cwd);
    result
}

/// Why no plan came out of `build_draft`.
#[derive(Debug, PartialEq)]
pub enum DraftError {
    /// The planning total ran out between requests.
    TotalLimit,
    /// The local template failed its graph check (reported as an `ERROR` event).
    Invalid(String),
}

impl From<TotalLimitReached> for DraftError {
    fn from(_: TotalLimitReached) -> DraftError {
        DraftError::TotalLimit
    }
}

/// `buildPlanDraft`.
pub async fn build_draft(input: &PlanInput, budget: &mut Budget, out: &mpsc::Sender<Stream>) -> Result<Planned, DraftError> {
    let workers = candidate_workers(&input.agents, &input.supervisor_id);
    let level = input.assessment.level;
    if level == super::complexity::Level::Low && input.attachments.is_empty() && input.feedback.is_empty() {
        let mut draft = template_draft(input, &workers).map_err(DraftError::Invalid)?;
        draft.plan_markdown = format!("**本地模板方案**\n\n{}", draft.plan_markdown);
        return Ok(budget.finish(draft, "template", None));
    }
    let prompt = planning_prompt(input, &workers);
    let supervisor = find_agent(&input.agents, &input.supervisor_id);
    let route = input.supervisor_route.as_ref();
    let api_planner = route.is_some_and(|r| r["targetKind"] == "api") || supervisor.is_some_and(|s| s["kind"] == "api");
    if api_planner {
        match &input.api {
            Some(target) => {
                if let Some(planned) = super::api_model::plan(input, target, &prompt, &workers, budget, out).await? {
                    return Ok(planned);
                }
            }
            None => budget.diagnostics.push("API 规划已跳过：服务商尚未配置。".into()),
        }
    } else {
        budget.diagnostics.push("API 规划已跳过：未选择 API 规划模型。".into());
    }
    let routed_cli = route.filter(|r| r["targetKind"] == "cli").and_then(|r| find_agent(&input.agents, s(r, "agentId")));
    let installed_claude = input.agents.iter().find(|a| a["id"] == "claude" && a["installed"] == true);
    let usable = |a: &&Value| {
        a["id"] == "claude" && a["kind"] == "cli" && a["installed"] == true && a["executablePath"].as_str().is_some_and(|p| !p.is_empty())
    };
    let planner = [routed_cli, supervisor, installed_claude].into_iter().flatten().find(usable);
    let Some(planner) = planner else {
        budget.diagnostics.push("CLI 规划已跳过：当前规划路由未配置支持禁用工具和 MCP 的 Claude CLI。".into());
        return Ok(blocked(budget));
    };
    if routed_cli.or(supervisor).map(|a| &a["id"]) != Some(&planner["id"]) {
        budget.diagnostics.push("已降级至禁用工具的 Claude CLI：首选本地规划模型无法隔离工具。".into());
    }
    if input.attachments.iter().any(|a| a["previewText"].as_str().is_none_or(str::is_empty)) {
        budget.diagnostics.push("禁用工具的 CLI 无法读取附件原件；规划仅使用消息和可用的附件摘要。".into());
    }
    let override_model = route
        .filter(|r| r["targetKind"] == "cli" && r["agentId"] == planner["id"])
        .and_then(|r| r["modelId"].as_str())
        .filter(|m| !m.is_empty() && *m != "default-model");
    let model = planning_model(override_model);
    if override_model.is_some() && model.is_none() {
        budget.diagnostics.push("路由模型不是 Claude 原生名称，已使用 Claude CLI 用户配置的默认模型。".into());
    }
    let probe = Arc::new(CliProbe::default());
    *probe.model.lock().unwrap_or_else(|p| p.into_inner()) = "default-model".into();
    *probe.failure.lock().unwrap_or_else(|p| p.into_inner()) = "Claude CLI 启动失败，请检查程序路径和运行权限。".into();
    let executable = s(planner, "executablePath").to_string();
    let parse = |raw: &str| plan_json::parse(raw, &workers);
    let generate = |text: String, limit: Duration| {
        let (probe, executable, model, out) = (probe.clone(), executable.clone(), model.clone(), out.clone());
        let (cwd, level) = (input.workspace.clone(), level.as_str());
        async move {
            match run_claude(
                Cli { executable: &executable, cwd: &cwd, level, model: model.as_deref(), system: None },
                &text,
                limit,
                &out,
                &probe,
            )
            .await
            {
                Ok(text) => Some(text),
                Err(reason) => {
                    *probe.failure.lock().unwrap_or_else(|p| p.into_inner()) = reason;
                    None
                }
            }
        }
    };
    if let Some(planned) = budget.request("cli", &prompt, probe.as_ref(), generate, parse).await? {
        return Ok(planned);
    }
    Ok(blocked(budget))
}

fn blocked(budget: &Budget) -> Planned {
    let mut parts = vec![
        "## 方案生成受阻".to_string(),
        "没有生成可验证的任务图，未派发任何任务。请切换可用的规划模型，或在方案卡上提交修订。".to_string(),
    ];
    parts.extend(budget.diagnostics.iter().map(|d| format!("- {d}")));
    budget.finish(Draft { plan_markdown: parts.join("\n\n"), ..Draft::default() }, "blocked", budget.last_model())
}

/// The plan drafted when the planning total ran out (`generateExecutionPlanDraft`).
pub fn total_limit_draft(budget: &mut Budget) -> Planned {
    budget.diagnostics.push("规划总时限已到，未派发任务。".into());
    let draft = Draft { plan_markdown: "## 规划总超时，未派发任务。请调整时限后重试。".into(), ..Draft::default() };
    budget.finish(draft, "blocked", budget.last_model())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::complexity::{self, Input};

    fn input(goal: &str, feedback: Vec<String>) -> PlanInput {
        PlanInput {
            api: None,
            workspace: "/w".into(),
            supervisor_id: "claude".into(),
            goal: goal.into(),
            attachments: vec![],
            memories: vec![json!({"ruleSummary": "用 pnpm"})],
            agents: vec![
                json!({"id": "claude", "name": "claude", "displayName": "Claude Code", "kind": "cli", "installed": true, "roleTag": "主控"}),
                json!({"id": "codex", "name": "codex", "displayName": "Codex CLI", "kind": "cli", "installed": true, "roleTag": "工程师"}),
            ],
            feedback,
            assessment: complexity::assess(&Input { text: goal, ..Input::default() }),
            supervisor_route: None,
            worker_preview: None,
            policy: json!({}),
        }
    }

    #[test]
    fn the_prompt_lists_members_memory_feedback_and_goal() {
        let i = input("实现 src/a.ts", vec!["改成 b".into()]);
        let prompt = planning_prompt(&i, &candidate_workers(&i.agents, "claude"));
        assert!(prompt.starts_with("[皇冠主控管理者人设]\n你是 AgentOffice"));
        assert!(prompt.contains("[项目长期记忆]\n- 用 pnpm"));
        assert!(prompt.contains(
            "[可派发成员清单]\n- codex (Codex CLI, 工程师)\n\n---\n\n[用户修改意见历史]\n1. 改成 b\n\n[用户目标]\n实现 src/a.ts"
        ));
        assert!(prompt.ends_with("  ]\n}"));
    }

    #[test]
    fn the_template_splits_verification_for_file_goals() {
        let i = input("改 src/a.ts", vec![]);
        let draft = template_draft(&i, &candidate_workers(&i.agents, "claude")).unwrap();
        assert_eq!(draft.proposed_tasks.len(), 2);
        assert_eq!(draft.proposed_tasks[0]["writeScope"], json!(["src/a.ts"]));
        assert_eq!(draft.proposed_tasks[1]["dependsOn"], json!(["task_1"]));
        assert!(draft.plan_markdown.contains("1. **核心实现：改 src/a.ts** → 委派 `Codex CLI` (目标文件: `src/a.ts`)"));
        let plain = template_draft(&input("你好", vec![]), &candidate_workers(&i.agents, "claude")).unwrap();
        assert_eq!(plain.proposed_tasks.len(), 1);
        assert!(plain.proposed_tasks[0].get("writeScope").is_none());
    }

    #[test]
    fn members_are_found_by_id_alias_or_name() {
        let agents = [json!({"id": "qwen", "name": "qwen", "displayName": "Qwen Code"})];
        assert!(find_agent(&agents, "千问").is_some());
        assert!(find_agent(&agents, "Qwen Code").is_some());
        assert!(find_agent(&agents, "nobody").is_none());
    }

    /// A planning CLI that writes more than the bound is stopped and the request fails.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_endless_planning_output_is_cut_off() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::util::test_dir("planner-bound");
        let stub = dir.join("claude");
        std::fs::write(&stub, "#!/usr/bin/env node\nconst c='x'.repeat(1<<20);(function w(){process.stdout.write(c,w)})();\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, mut rx) = mpsc::channel(1024);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let probe = CliProbe { model: Mutex::new(String::new()), failure: Mutex::new(String::new()) };
        let cli = Cli { executable: stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
        let result = run_claude(cli, "goal", Duration::from_secs(60), &tx, &probe).await;
        assert_eq!(result, Err(PLANNER_OVERFLOW.to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
