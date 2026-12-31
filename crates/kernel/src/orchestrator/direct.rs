//! The supervisor's direct answer to light chat and status questions (`orchestrateUserDirective`
//! fast path and `tryDirectSupervisorReply` / `tryRunCliPlanner` of ops-planning.ts): the answer
//! streams into one chat message; a status question with no answer gets the deterministic
//! status report; a request that needs a real file, image or page goes on to planning with the
//! same message.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::budget::Limits;
use super::claude_quota::QuotaStop;
use super::parse::Stream;
use super::planner::{MAX_PLANNER_STDOUT_BYTES, find_agent};
use super::plans::{StepResult, agents_updated, display_name, emit, msg, str_of, streaming, terminal};
use super::routing::DEFAULT_SUPERVISOR_SYSTEM_PROMPT;
use super::store::{self, MessagePatch};
use super::text::{js_trim, js_trim_end, strip_model_thinking_tags};
use super::{ACTIVE_THREAD_STATUSES, Overlay};
use crate::process::{self, Env, Output, Spec};
use crate::server::Shared;
use crate::{repo, util};

const MEMORY_RULE: &str = "若下方提供了「[当前会话任务台账]」和「[最近对话记忆]」，请严格依据其中的真实任务状态、失败原因与对话上下文回答；如有未完成/进行中/失败任务，请明确指出具体任务名称与现状，严禁忽略上下文或声称不知道什么任务。重要约束：1) 只针对当前消息或最近一轮任务作答，禁止顺带罗列更早之前已完成的历史任务清单；2) 禁止输出内部思考过程或冗长排查经过，直接给出简洁结论与结果；3) 不要把本次回答、思考过程或总结记录单独写成工作区文档文件（如 .md/.txt），除非用户明确要求生成文件。";
const STATUS_RULE: &str =
    "请只针对当前正在进行或最近一轮任务的最新结果作答，客观说明是否完成及是否存在报错；严禁把更早之前的多个历史已完成任务重新列一遍。";
const API_LIMIT: Duration = Duration::from_secs(25);

pub struct Ask<'a> {
    pub session_id: &'a str,
    pub workspace: &'a str,
    pub supervisor: &'a str,
    pub agents: &'a [Value],
    pub goal: &'a str,
    /// Who said it when it was not the user in person (`scheduled_turn::speaker`).
    pub said_by: Option<&'a str>,
    /// Nobody watches (`unattended.rs`): the supervisor is held to reading, or not called.
    pub unattended: bool,
    pub session_memory: &'a str,
    pub status_inquiry: bool,
    pub policy: &'a Value,
}

/// How the fast path ended.
pub enum Outcome {
    /// The answer is in the chat and the session is settled.
    Answered,
    /// No usable answer: plan the message, reusing this placeholder message.
    Plan(String),
}

/// Streams answer text into the placeholder message: a delta event per piece, the text saved
/// at most every 500 ms.
/// A quiet one (no message) only collects the text and shows nothing in the terminal, as
/// `tryRunCliPlanner` without stream hooks.
pub(crate) struct Live<'a> {
    state: &'a Shared,
    session: &'a str,
    message: String,
    text: String,
    saved: Option<Instant>,
    /// The CLI's account had nothing left: there is no answer, and asking it again gets none.
    quota: Option<QuotaStop>,
    /// The cross-process `.cli.lock` could not be acquired, so the supervisor CLI was never started.
    lock_error: Option<String>,
}

impl<'a> Live<'a> {
    pub(crate) fn quiet(state: &'a Shared, session: &'a str) -> Self {
        Live { state, session, message: String::new(), text: String::new(), saved: None, quota: None, lock_error: None }
    }

    fn shows(&self) -> bool {
        !self.message.is_empty()
    }

    fn terminal(&self, text: &str) {
        if self.shows() {
            terminal(self.state, self.session, text, false);
        }
    }

    async fn push(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.text.push_str(delta);
        if !self.shows() {
            return;
        }
        self.state.hub.broadcast(&json!({
            "type": "MESSAGE_STREAM_DELTA", "sessionId": self.session, "messageId": self.message,
            "delta": delta, "content": self.text, "timestamp": util::now_ms(),
        }));
        if self.saved.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
            self.saved = Some(Instant::now());
            let (id, content) = (self.message.clone(), self.text.clone());
            let patch = MessagePatch { content: Some(content), ..MessagePatch::default() };
            // Only a preview: the answer must not wait for it while the database is busy.
            let _ = self.state.db.write_soon(move |tx| store::update_message(tx, &id, patch.clone())).await;
        }
    }
}

pub async fn reply(state: &Shared, ask: Ask<'_>) -> StepResult<Outcome> {
    let sid = ask.session_id.to_string();
    if let Some(s) = state.db.call(move |conn| store::set_status(conn, &sid, "PLANNING", Some(25.0))).await.map_err(msg)? {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    let title = if ask.status_inquiry { "正在核对会话任务进度" } else { "皇冠主控正在直接响应" };
    state.orchestrator.set_overlay(ask.supervisor, Some(Overlay { status: "PLANNING", progress: 40, title: Some(title.into()) }));
    agents_updated(state, ask.supervisor).await;
    let name = display_name(ask.agents, ask.supervisor);
    let (sid, sup, sup_name) = (ask.session_id.to_string(), ask.supervisor.to_string(), name.clone());
    let placeholder =
        state.db.call(move |conn| store::add_message(conn, &sid, (&sup, &sup_name), "EXECUTION_FEEDBACK", "")).await.map_err(msg)?;
    emit(state, "MESSAGE_ADDED", "message", streaming(&placeholder, true));
    terminal(state, ask.session_id, &format!("\x1b[36m[AgentOffice 主控]\x1b[0m {name} 正在直接响应...\r\n\r\n"), true);
    let mut live = Live {
        state,
        session: ask.session_id,
        message: str_of(&placeholder, "id"),
        text: String::new(),
        saved: None,
        quota: None,
        lock_error: None,
    };

    let mut answer = generate(state, &ask, &mut live).await.unwrap_or_default();
    if let Some(reason) = live.lock_error.take() {
        return Err(super::plan_gate::close_placeholder(state, ask.session_id, ask.supervisor, Some(&live.message), reason).await);
    }
    let quota = live.quota.take();
    if let Some(stop) = &quota
        && !ask.status_inquiry
    {
        // Planning would ask the same account once more.
        answer = quota_answer(stop, &live.text);
    }
    if answer.is_empty() && ask.status_inquiry {
        let sid = ask.session_id.to_string();
        let (threads, messages) =
            state.db.call(move |conn| Ok((repo::list_threads(conn, &sid)?, repo::list_messages(conn, &sid)?))).await.map_err(msg)?;
        answer = super::memory::status_report(&threads, &messages);
        terminal(state, ask.session_id, &format!("{}\r\n", answer.replace('\n', "\r\n")), false);
        if let Some(stop) = &quota {
            answer = format!("{}以下按任务记录回报。\n\n{answer}", stop.words());
        }
    }
    state.orchestrator.set_overlay(ask.supervisor, None);
    terminal(state, ask.session_id, "\r\n\x1b[32m[主控流式输出完成]\x1b[0m\r\n", false);

    if !answer.is_empty() && !ask.status_inquiry && quota.is_none() {
        let check = super::delivery_check::check_answer(ask.goal, &answer, ask.workspace);
        if !check.passed && check.needs_artifact() {
            let line = format!("\r\n\x1b[33m[交付落地核验未通过]\x1b[0m {}，正在转入工位任务拆解并实际落地...\r\n", check.summary);
            terminal(state, ask.session_id, &line, false);
            answer.clear();
        } else if !check.passed {
            answer = format!("{}\n\n> ⚠️ **交付落地核验提醒**：{}", js_trim_end(&answer), check.summary);
        }
    }

    let id = live.message.clone();
    if answer.is_empty() {
        let patch = MessagePatch {
            kind: Some("SUPERVISOR_PLAN".into()),
            content: Some("正在深度思考并编排技术执行方案...".into()),
            ..Default::default()
        };
        let id2 = id.clone();
        if let Some(m) = state.db.call(move |conn| store::update_message(conn, &id2, patch)).await.map_err(msg)? {
            emit(state, "MESSAGE_UPDATED", "message", streaming(&m, true));
        }
        return Ok(Outcome::Plan(id));
    }
    let patch = MessagePatch { content: Some(answer.clone()), ..MessagePatch::default() };
    let record = super::late::Record::Answer { message_id: id.clone(), content: answer, at: util::now_ms() };
    let stored = super::late::store(state, record, move |tx, _| store::update_message(tx, &id, patch.clone()));
    if let Some(m) = stored.await.map_err(msg)? {
        emit(state, "MESSAGE_UPDATED", "message", streaming(&m, false));
    }
    let sid = ask.session_id.to_string();
    let (active, waits) = state
        .db
        .call(move |conn| {
            let active =
                repo::list_threads(conn, &sid)?.iter().any(|t| ACTIVE_THREAD_STATUSES.contains(&t["status"].as_str().unwrap_or_default()));
            Ok((active, store::session_waits_for(conn, &sid)?))
        })
        .await
        .map_err(msg)?;
    if active {
        super::finish::recompute_completion(state, ask.session_id).await;
    } else {
        let (status, progress) = waits.map_or(("COMPLETED", Some(100.0)), |waits| (waits, None));
        let sid = ask.session_id.to_string();
        if let Some(s) = state.db.call(move |conn| store::set_status(conn, &sid, status, progress)).await.map_err(msg)? {
            emit(state, "SESSION_UPDATED", "session", s);
        }
    }
    agents_updated(state, ask.supervisor).await;
    Ok(Outcome::Answered)
}

/// What the chat says when the account had nothing left: what was already answered, then why it ends there.
fn quota_answer(stop: &QuotaStop, streamed: &str) -> String {
    let said = stop.said.as_deref().unwrap_or_default();
    let streamed = js_trim(streamed);
    let part = js_trim(streamed.strip_suffix(said).unwrap_or(streamed));
    if part.is_empty() { stop.words() } else { format!("{part}\n\n> ⚠️ 回答到这里中断了。{}", stop.words()) }
}

fn persona(policy: &Value) -> &str {
    policy["supervisorSystemPrompt"].as_str().map(js_trim).filter(|p| !p.is_empty()).unwrap_or(DEFAULT_SUPERVISOR_SYSTEM_PROMPT)
}

/// The heading over the message: `own`, or that a scheduled task says it.
pub(super) fn heading(said_by: Option<&str>, own: &str) -> String {
    match said_by {
        Some(who) => format!("[{who}到点发来的话，用户此刻不在说话]"),
        None => format!("[{own}]"),
    }
}

/// `tryDirectSupervisorReply`: `None` when the supervisor gave no usable answer.
async fn generate(state: &Shared, ask: &Ask<'_>, live: &mut Live<'_>) -> Option<String> {
    let supervisor = find_agent(ask.agents, ask.supervisor)?.clone();
    let persona = persona(ask.policy);
    let tone = crate::world::persona::for_agent(state, ask.supervisor).await;
    if supervisor["kind"] == "api" {
        let secrets = state.secrets.clone();
        let sup = supervisor.clone();
        let target = state.db.call(move |conn| super::api_model::planner_target(conn, &secrets, None, Some(&sup))).await.ok().flatten();
        if let Some(target) = target {
            let base = target.system.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| persona.to_string());
            let system = if tone.is_empty() { format!("{base}\n\n{MEMORY_RULE}") } else { format!("{base}\n\n{MEMORY_RULE}\n\n{tone}") };
            let current = format!("{}\n{}", heading(ask.said_by, "指挥官当前消息"), ask.goal);
            let user: Vec<&str> = [ask.session_memory, &current, if ask.status_inquiry { STATUS_RULE } else { "" }]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>();
            let user = user.join("\n\n");
            let estimate = state.quotas.record_prompt(&target.agent_id, &format!("{system}\n{user}"), Some(&target.model));
            let reply = super::api_model::generate_with_usage(&target, &target.model, &system, &user, API_LIMIT).await.ok()?;
            state.quotas.reconcile_telemetry(&target.agent_id, &target.model, &reply.usage, estimate, 0);
            agents_updated(state, ask.supervisor).await;
            let reply = reply.text;
            terminal(state, ask.session_id, &reply.replace('\n', "\r\n"), false);
            let clean = js_trim(&strip_model_thinking_tags(&reply)).to_string();
            live.push(&clean).await;
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    let executable = supervisor["executablePath"].as_str().filter(|p| !p.is_empty())?;
    if supervisor["kind"] != "cli" || supervisor["installed"] != true {
        return None;
    }
    let prompt = [
        format!("[皇冠主控管理者人设]\n{persona}\n{MEMORY_RULE}"),
        tone,
        ask.session_memory.to_string(),
        format!(
            "{}\n请用自然、准确、简洁的中文 Markdown 直接回答以下问题（无需修改代码或输出 JSON 方案书）：\n{}",
            heading(ask.said_by, "用户指令"),
            ask.goal
        ),
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let id = str_of(&supervisor, "id");
    let mcp = super::memory::supervisor_mcp_config(state);
    let mcp = mcp.is_file().then_some(mcp.as_path());
    let args = if ask.unattended { super::unattended::cli_args(&id, &prompt)? } else { cli_args(&id, &prompt, ask.workspace, mcp)? };
    let limit = Duration::from_secs(Limits::from_json(&ask.policy["planningTimeoutSeconds"]).low);
    // `effectiveModel` of `tryRunCliPlanner`: the supervisor's quota model, else its configured one.
    let model = supervisor["quota"]["modelId"].as_str().or_else(|| supervisor["modelId"].as_str()).map(str::to_string);
    let out = run_cli(
        state,
        &id,
        executable,
        args,
        live,
        &CliUsage {
            cwd: ask.workspace,
            limit,
            est_prompt: 0,
            meter_prompt: Some((&prompt, ask.supervisor)),
            model,
            prompt_chars: super::text::js_len(&prompt),
            // These arguments are the ordinary ones, which hold nobody to reading: with nobody there, a prompt that is
            // too long gets no answer.
            by_stdin: if ask.unattended { None } else { by_stdin(&id, &prompt, ask.workspace, mcp) },
            instead: if ask.status_inquiry { "已改为按任务记录回报进度" } else { "已改为先生成执行方案" },
        },
    )
    .await;
    agents_updated(state, ask.supervisor).await;
    let out = out?;
    let text = super::cleaner::extract(&id, &out, &out, 28_000);
    (!text.is_empty()).then_some(text)
}

/// The arguments `tryRunCliPlanner` gives each supervisor CLI for an answer with tools.
pub(super) fn cli_args(id: &str, prompt: &str, cwd: &str, mcp: Option<&std::path::Path>) -> Option<Vec<String>> {
    let p = prompt.to_string();
    let v = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let args = match id {
        "claude" => {
            let mut a = v(&["-p"]);
            a.push(p);
            a.extend(v(&["--effort", "low", "--output-format", "stream-json", "--verbose", "--include-partial-messages"]));
            if let Some(path) = mcp {
                a.extend(["--mcp-config".to_string(), path.to_string_lossy().into_owned()]);
            }
            a
        }
        "codex" => {
            let mut a = v(&["exec", "-c", "model_reasoning_effort=low", "--skip-git-repo-check", "--cd", cwd]);
            a.push(p);
            a
        }
        "opencode" => {
            let mut a = v(&["run", "--format", "json"]);
            a.push(p);
            a
        }
        "antigravity" => {
            let mut a = v(&["-p"]);
            a.push(p);
            a.extend(v(&["--output-format", "stream-json", "--effort", "low", "--add-dir", cwd]));
            a
        }
        "grok" => vec!["-p".into(), p, "--output-format".into(), "streaming-json".into()],
        "cursor" => {
            let mut a =
                v(&["-p", "--mode", "plan", "--output-format", "stream-json", "--stream-partial-output", "--trust", "--workspace", cwd]);
            a.push(p);
            a
        }
        "codebuddy" => vec!["-p".into(), p, "--permission-mode".into(), "plan".into(), "--output-format".into(), "stream-json".into()],
        "gemini" | "qwen" => vec!["-p".into(), p, "--output-format".into(), "stream-json".into()],
        "kimi" => vec!["-p".into(), p, "--plan".into(), "--output-format".into(), "stream-json".into()],
        "copilot" => vec!["-p".into(), p, "--output-format".into(), "json".into(), "--no-ask-user".into()],
        _ => return None,
    };
    Some(args)
}

/// A prompt handed over on standard input, and the arguments that say so.
pub(crate) struct ByStdin<'a> {
    args: Vec<String>,
    prompt: &'a str,
}

/// The CLIs that document it, with their other arguments as in [`cli_args`]: `claude -p` without a prompt
/// (<https://code.claude.com/docs/en/headless>, up to 10 MB) and `codex exec -`
/// (<https://learn.chatgpt.com/docs/non-interactive-mode>), both read 2026-12-26.
pub(super) fn by_stdin<'a>(id: &str, prompt: &'a str, cwd: &str, mcp: Option<&std::path::Path>) -> Option<ByStdin<'a>> {
    let args = match id {
        "claude" => {
            let mut args = cli_args(id, "", cwd, mcp)?;
            args.remove(1);
            args
        }
        "codex" => cli_args(id, "-", cwd, mcp)?,
        _ => return None,
    };
    Some(ByStdin { args, prompt })
}

/// Runs the supervisor CLI and streams its output; `None` on failure, time out or no text. Each
/// CLI's output is parsed live by the parser `tryRunCliPlanner` picks (`parse::Stream`): the
/// structured CLIs' terminal text and answer deltas, Codex's raw output and the deltas of its
/// answer section. The answer is the parser's final text (for Codex, the raw output when its
/// answer section is empty).
/// Builds the process spec for a direct-chat member AI CLI invocation.
/// Requests full-subtree containment so Linux runs it through the pipe-mode shim (ruling M2).
fn direct_cli_spec(
    executable: &str,
    args: Vec<String>,
    cwd: &str,
    env: Vec<(String, Option<String>)>,
    limit: Duration,
    output: Output,
) -> Spec {
    Spec::new(executable, args).cwd(cwd).env(Env::Worker(env)).time_limit(limit).output(output).contain_subtree()
}

/// What the terminal says when the prompt does not fit: the supervisor is meant, and what comes instead.
fn too_long_line(usage: &CliUsage<'_>) -> String {
    let msg = super::receipt::supervisor_prompt_too_long_message(usage.prompt_chars);
    format!("\x1b[33m[对话内容太长]\x1b[0m {msg}，{}。\r\n", usage.instead)
}

/// Recognises `SpawnError::CommandLineTooLong` separately from other spawn failures so `run_cli`
/// can surface a plain-language notice and log `PROMPT_TOO_LONG` before falling back to planning.
fn classify_spawn_error(err: process::SpawnError) -> Option<process::cmdline::TooLong> {
    match err {
        process::SpawnError::CommandLineTooLong(too_long) => Some(too_long),
        _ => None,
    }
}

/// Whether the command line could not carry the prompt: too long, or a batch file, whose command line takes
/// no line break. Nothing was started then.
fn does_not_fit(err: &process::SpawnError) -> bool {
    matches!(err, process::SpawnError::CommandLineTooLong(_) | process::SpawnError::Quote(_))
}

pub(crate) async fn run_cli(
    state: &Shared,
    id: &str,
    executable: &str,
    args: Vec<String>,
    live: &mut Live<'_>,
    usage: &CliUsage<'_>,
) -> Option<String> {
    let (cwd, limit) = (usage.cwd, usage.limit);
    // The streamed output is counted as it arrives, the CLI's own totals replace the estimates.
    let model = usage.model.clone().or_else(|| state.quotas.model(id)).unwrap_or_else(|| format!("{id}-default"));
    let mut est_completion = 0u64;
    let mut env = vec![("AGENT_OFFICE_ROLE".to_string(), Some("supervisor".to_string()))];
    match id {
        "claude" => env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(), Some("1".into()))),
        "grok" => env.push(("GROK_DISABLE_AUTOUPDATER".into(), Some("1".into()))),
        _ => {}
    }
    let start = |args: Vec<String>, stdin: bool| {
        let (stdout_tx, stdout_rx) = mpsc::channel::<String>(64);
        let (stderr_tx, stderr_rx) = mpsc::channel::<String>(16);
        let mut spec =
            direct_cli_spec(executable, args, cwd, env.clone(), limit, Output::Channels { stdout: stdout_tx, stderr: stderr_tx });
        spec.stdin = stdin;
        async move { process::spawn_async(spec).await.map(|running| (running, stdout_rx, stderr_rx)) }
    };
    let _direct_cli_guard = match crate::local::killed_locks::hold_direct_cli_in(&state.data_dir, std::path::Path::new(cwd)).await {
        Ok(guard) => guard,
        Err(err) => {
            let reason = err.user_message();
            live.terminal(&format!("\x1b[31m[主控没有启动]\x1b[0m {reason}\r\n"));
            live.lock_error = Some(reason.to_string());
            return None;
        }
    };
    // Acquire `.cli.lock` BEFORE metering prompt tokens so a lock failure leaves memory and
    // `quota-usage.json` byte-for-byte untouched (Invariant 丙), while the happy path emits the
    // exact same writes, events, and order as before.
    let est_prompt = if let Some((prompt_text, supervisor_id)) = usage.meter_prompt {
        let est = state.quotas.record_prompt(id, prompt_text, usage.model.as_deref());
        agents_updated(state, supervisor_id).await;
        est
    } else {
        usage.est_prompt
    };
    let mut started = start(args, false).await;
    let mut input = None;
    if let (Err(err), Some(long)) = (&started, &usage.by_stdin)
        && does_not_fit(err)
    {
        input = Some(long.prompt);
        started = start(long.args.clone(), true).await;
    }
    let (running, mut stdout_rx, mut stderr_rx) = match started {
        Ok(started) => started,
        Err(err) => {
            if let Some(reason) = err.no_open_files() {
                live.terminal(&format!("\x1b[31m[主控没有启动]\x1b[0m {reason}\r\n"));
                crate::logging::warn("DIRECT", "打开的文件到了上限，主控没有启动", json!({ "error": err.to_string() }));
            }
            if let Some(too_long) = classify_spawn_error(err) {
                live.terminal(&too_long_line(usage));
                crate::logging::warn(
                    "DIRECT",
                    "主控提示词太长，未启动",
                    json!({"code": super::receipt::PROMPT_TOO_LONG, "units": too_long.units, "limit": too_long.limit}),
                );
            }
            return None;
        }
    };
    if running.is_degraded() {
        live.terminal(&super::degraded::started());
    }
    let mut parser = Stream::for_agent(id);
    let mut raw = String::new();
    let (mut out_open, mut err_open) = (true, true);
    // Written while the output is read: a CLI may speak before it has read everything, or never read it.
    let mut feed_input = Box::pin(async {
        if let Some(prompt) = input {
            running.write(prompt.as_bytes()).await;
            running.close_input().await;
        }
    });
    let mut feeding = input.is_some();
    while out_open || err_open {
        tokio::select! {
            () = &mut feed_input, if feeding => feeding = false,
            chunk = stdout_rx.recv(), if out_open => match chunk {
                Some(chunk) => {
                    if raw.len() + chunk.len() > MAX_PLANNER_STDOUT_BYTES {
                        if running.stop().await.degraded {
                            live.terminal(&super::degraded::ended());
                        }
                        return None;
                    }
                    raw.push_str(&chunk);
                    match parser.as_mut() {
                        Some(parser) => {
                            let feed = parser.feed(&chunk);
                            // Structured CLIs count their terminal text, Codex its answer deltas.
                            let counted = if parser.structured() { &feed.terminal } else { &feed.delta };
                            if !counted.is_empty() {
                                est_completion += state.quotas.record_stream_delta(id, counted, Some(&model));
                            }
                            // Codex's terminal text is the raw chunk, shown with CRLF line ends.
                            live.terminal(&if parser.structured() { feed.terminal } else { feed.terminal.replace('\n', "\r\n") });
                            live.push(&feed.delta).await;
                        }
                        None => live.terminal(&chunk.replace('\n', "\r\n")),
                    }
                }
                None => out_open = false,
            },
            chunk = stderr_rx.recv(), if err_open => match chunk {
                Some(chunk) if !chunk.trim().is_empty() => {
                    live.terminal(&format!("\x1b[90m{}\x1b[0m", chunk.replace('\n', "\r\n")));
                }
                Some(_) => {}
                None => err_open = false,
            },
        }
    }
    // Nobody listens to a CLI that has closed its output; what it did not read by now it does not get.
    drop(feed_input);
    if feeding {
        running.close_input().await;
    }
    let finished = running.wait().await;
    if finished.timed_out {
        if finished.degraded {
            live.terminal(&super::degraded::ended());
        }
        return None;
    }
    let text = match parser.as_mut() {
        Some(parser) => {
            let feed = parser.flush();
            live.terminal(&feed.terminal);
            live.push(&feed.delta).await;
            let final_text = parser.final_text();
            if parser.structured() {
                // The stream's totals replace both estimates; without them an answer nobody counted
                // is counted once.
                match parser.aggregated() {
                    Some(tokens) => {
                        let telemetry = crate::quota::Telemetry {
                            prompt_tokens: tokens.input.map(|t| t.max(0) as u64),
                            completion_tokens: tokens.output.map(|t| t.max(0) as u64),
                            total_tokens: tokens.total.map(|t| t.max(0) as u64),
                            ..Default::default()
                        };
                        state.quotas.reconcile_telemetry(id, &model, &telemetry, est_prompt, est_completion);
                    }
                    None if !final_text.is_empty() && est_completion == 0 => {
                        state.quotas.record_stream_delta(id, &final_text, Some(&model));
                    }
                    None => {}
                }
            } else if let Some(total) = reported_total(&raw) {
                // Codex prints its total ("tokens used").
                let telemetry = crate::quota::Telemetry { total_tokens: Some(total), ..Default::default() };
                state.quotas.reconcile_telemetry(id, &model, &telemetry, est_prompt, est_completion);
            }
            match final_text {
                text if text.is_empty() && !parser.structured() => strip_model_thinking_tags(&raw),
                text => text,
            }
        }
        None => strip_model_thinking_tags(&raw),
    };
    if finished.degraded {
        live.terminal(&super::degraded::ended());
    }
    if let Some(Stream::Claude(claude)) = &parser
        && let Some(stop) = claude.quota_stop()
    {
        live.terminal(&format!("\r\n\x1b[33m[额度]\x1b[0m {}\r\n", stop.words()));
        live.quota = Some(stop.clone());
        return None;
    }
    if finished.code != Some(0) {
        return None;
    }
    (!js_trim(&text).is_empty()).then_some(text)
}

/// Where and how long a supervisor CLI runs, and how its prompt is metered once `.cli.lock` is held.
pub(crate) struct CliUsage<'a> {
    pub cwd: &'a str,
    pub limit: Duration,
    /// Pre-recorded prompt estimate when `meter_prompt` is `None` (direct unit tests).
    pub est_prompt: u64,
    /// `(prompt_text, supervisor_id)` to meter via `quotas.record_prompt` + `agents_updated` only
    /// AFTER `.cli.lock` is acquired so lock failures never record usage (Invariant 丙).
    pub meter_prompt: Option<(&'a str, &'a str)>,
    /// The model it was recorded under (`effectiveModel`); the quota's model when none.
    pub model: Option<String>,
    /// UTF-16 code-unit length of the prompt passed to the CLI (`js_len(&prompt)`).
    pub prompt_chars: usize,
    /// How this CLI takes a prompt its command line has no room for.
    pub by_stdin: Option<ByStdin<'a>>,
    /// What the caller does when there is no answer (`too_long_line`).
    pub instead: &'static str,
}

/// `tokens used` / `total tokens` and the number after it in Codex's output (`tokMatch` of
/// `tryRunCliPlanner`); `None` when absent or not above 0.
fn reported_total(raw: &str) -> Option<u64> {
    static TOTAL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| super::text::re(r"(?i)(?:tokens?\s*used|total[_\s]*tokens?)\s*[:=]?\s*[\r\n]*([0-9,.]+)"));
    let n: f64 = TOTAL.captures(raw)?[1].replace(',', "").parse().ok()?;
    (n.is_finite() && n > 0.0).then(|| n.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_cli_spec_requests_subtree_containment() {
        let (out_tx, _out_rx) = mpsc::channel(1);
        let (err_tx, _err_rx) = mpsc::channel(1);
        let spec = direct_cli_spec(
            "codex",
            vec!["exec".into()],
            "/w",
            vec![],
            Duration::from_secs(30),
            Output::Channels { stdout: out_tx, stderr: err_tx },
        );
        assert!(spec.contain_subtree);
        assert!(!spec.stdin);
    }

    /// The supervisor's terminal says at both ends that the run had no containment, also when the time limit or too
    /// much output ended it.
    #[tokio::test]
    async fn a_degraded_answer_says_so() {
        let (dir, state) = super::super::exit_confirm::test_state("direct-degraded");
        let mut events = state.hub.tap_for_test();
        let flood = "const b='x'.repeat(65535)+'\\n';const w=()=>{while(process.stdout.write(b));process.stdout.once('drain',w)};w()";
        let runs =
            [("console.log('好')", 60, true), ("setInterval(()=>{},1000)", 1, true), (flood, 60, true), ("console.log('好')", 60, false)];
        for (script, limit, denied) in runs {
            let mut live =
                Live { state: &state, session: "s", message: "m".into(), text: String::new(), saved: None, quota: None, lock_error: None };
            let limit = Duration::from_secs(limit);
            let usage = CliUsage {
                cwd: dir.to_str().unwrap(),
                limit,
                est_prompt: 0,
                meter_prompt: None,
                model: None,
                prompt_chars: 1,
                by_stdin: None,
                instead: "",
            };
            let answer = {
                let _denied = denied.then(crate::containment::denied::deny);
                run_cli(&state, "other", "node", vec!["-e".into(), script.into()], &mut live, &usage).await
            };
            assert_eq!(answer.is_some(), script.starts_with("console"), "{answer:?}");
            let mut said = String::new();
            while let Ok(event) = events.try_recv() {
                said.push_str(event["data"].as_str().unwrap_or_default());
            }
            let (started, ended) = (said.find(&super::super::degraded::started()), said.find(&super::super::degraded::ended()));
            assert_eq!((started.is_some(), ended.is_some()), (denied, denied), "{:?}", super::super::text::js_tail(&said, 400));
            assert!(!denied || started < ended);
            // They are shown, and are no part of the answer.
            assert!(!live.text.contains("降级") && !answer.unwrap_or_default().contains("降级"));
        }
    }

    #[test]
    fn codex_reports_its_total_after_tokens_used() {
        assert_eq!(reported_total("codex\n答案\ntokens used\n1,234\n"), Some(1234));
        assert_eq!(reported_total("Total tokens: 56"), Some(56));
        assert_eq!(reported_total("tokens used\n0"), None);
        assert_eq!(reported_total("没有数字"), None);
    }

    #[test]
    fn direct_too_long_falls_back_without_starting() {
        let too_long = process::cmdline::TooLong { units: 33_000, limit: 32_000 };
        assert_eq!(classify_spawn_error(process::SpawnError::CommandLineTooLong(too_long)), Some(too_long));
        assert_eq!(classify_spawn_error(process::SpawnError::Start(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"))), None);
    }

    #[test]
    fn only_the_prompt_leaves_the_arguments_for_standard_input() {
        let mcp = std::path::Path::new("/d/mcp.json");
        let claude = by_stdin("claude", "很长", "/w", Some(mcp)).unwrap();
        assert_eq!(claude.prompt, "很长");
        assert_eq!(
            claude.args,
            [
                "-p",
                "--effort",
                "low",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--mcp-config",
                "/d/mcp.json"
            ]
        );
        let codex = by_stdin("codex", "很长", "/w", Some(mcp)).unwrap();
        assert_eq!(codex.args, ["exec", "-c", "model_reasoning_effort=low", "--skip-git-repo-check", "--cd", "/w", "-"]);
        for other in ["opencode", "antigravity", "grok", "cursor", "codebuddy", "gemini", "qwen", "kimi", "copilot", "aider"] {
            assert!(by_stdin(other, "很长", "/w", None).is_none(), "{other}");
        }
    }

    #[test]
    fn a_supervisor_that_cannot_take_the_prompt_is_not_called_a_member() {
        let usage = |instead| CliUsage {
            cwd: "/w",
            limit: Duration::ZERO,
            est_prompt: 0,
            meter_prompt: None,
            model: None,
            prompt_chars: 40_000,
            by_stdin: None,
            instead,
        };
        let line = too_long_line(&usage("已改为先生成执行方案"));
        assert!(line.contains("这次对话的内容太长（约 40000 字），主控无法直接回答，已改为先生成执行方案。"), "{line}");
        for wrong in ["成员", "任务", "。，"] {
            assert!(!line.contains(wrong), "{wrong}: {line}");
        }
        assert!(too_long_line(&usage("已改为按任务记录回报进度")).contains("主控无法直接回答，已改为按任务记录回报进度。"));
    }

    /// See `in_git_hook`: a kernel started from a hook must not send a member's git elsewhere.
    #[tokio::test]
    async fn a_direct_member_does_not_get_the_git_variables_of_a_hook() {
        let Some(probe) =
            crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_direct_member_does_not_get_the_git_variables_of_a_hook"))
                .await
        else {
            return;
        };
        let own = probe.own();
        let spec =
            direct_cli_spec(&probe.cli(), vec![], &own.to_string_lossy(), vec![], Duration::from_secs(60), Output::Capture(64 * 1024));
        assert!(process::spawn_async(spec).await.unwrap().wait().await.success());
        probe.check(&own, true);
    }

    /// LFLOCKR7: When `hold_direct_cli` fails after retries, `direct::reply` MUST refuse to start
    /// the supervisor CLI, return `Err` with the exact plain-language message, close the
    /// placeholder with that message (`streaming: false`), write the failure to the supervisor
    /// terminal, clear the supervisor overlay, and return the session status to `IDLE`.
    #[tokio::test(flavor = "multi_thread")]
    async fn direct_reply_refuses_to_start_cli_and_returns_session_to_idle_on_cli_lock_failure() {
        let (_dir, state) = super::super::exit_confirm::test_state("direct-cli-lock-fail");
        let id = "0123456789ab";
        let mirror = state.data_dir.join("local").join(id).join("mirror");
        std::fs::create_dir_all(mirror.join(".git")).unwrap();
        crate::local::killed_locks::note_registered_project(&state.data_dir, id);

        // Block `<data>/local-locks` with a regular file so `hold_direct_cli` fails every retry.
        let locks_dir = state.data_dir.join("local-locks");
        if locks_dir.is_dir() {
            std::fs::remove_dir_all(&locks_dir).unwrap();
        }
        std::fs::write(&locks_dir, b"block-locks-dir").unwrap();

        // Stand-in supervisor CLI that writes a marker if it ever runs.
        let cli_dir = util::test_dir("direct-cli-lock-fail-cli");
        let ran_marker = cli_dir.join("should-not-run.marker");
        let script = format!(
            "fs.writeFileSync({}, 'ran'); say('不应回答');",
            serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
        );
        let exe = stdin_tests::stand_in(&cli_dir, "claude", &script);
        let cli = json!({
            "id": "claude",
            "name": "claude",
            "displayName": "Claude",
            "kind": "cli",
            "installed": true,
            "executablePath": exe,
        });
        *state.cli_store.write().unwrap() = vec![cli.clone()];

        let mirror_str = mirror.to_string_lossy().into_owned();
        let ws = mirror_str.clone();
        let created = state
            .db
            .call(move |conn| {
                repo::create_session(
                    conn,
                    repo::NewSession {
                        title: Some("锁失败测试".into()),
                        workspace_path: Some(ws.clone()),
                        supervisor_agent_id: Some("claude".into()),
                        require_plan_approval: Some(true),
                    },
                    &ws,
                    "claude",
                )
            })
            .await
            .unwrap();
        let session_id = created["id"].as_str().unwrap().to_string();

        let mut events = state.hub.tap_for_test();
        let agents = [cli];
        let policy = json!({});
        let ask = Ask {
            session_id: &session_id,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "你好",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        };

        let result = reply(&state, ask).await;
        let expected = crate::local::killed_locks::DIRECT_CLI_LOCK_FAILED_MESSAGE;
        assert_eq!(result.err().as_deref(), Some(expected), "direct::reply must fail with exact lock message");
        assert!(!ran_marker.exists(), "supervisor CLI must NEVER start when .cli.lock fails");

        // Session must return to IDLE (not stuck in PLANNING).
        let sid = session_id.clone();
        let (session, messages) =
            state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_messages(conn, &sid)?))).await.unwrap();
        assert_eq!(session["planStatus"], json!("IDLE"), "session must return to IDLE after CLI lock failure");
        assert_eq!(messages.len(), 1, "placeholder message must be updated in place");
        assert_eq!(messages[0]["content"], json!(expected), "placeholder must hold exact user-facing message");

        // Supervisor overlay must be cleared.
        let mut check_agents = vec![json!({"id": "claude", "status": "IDLE", "progress": 0})];
        state.orchestrator.apply_overlays(&mut check_agents);
        assert_eq!(check_agents[0]["status"], json!("IDLE"), "supervisor overlay must be cleared");

        // Events: supervisor terminal received the failure line, and placeholder closed with streaming=false.
        let mut terminal_text = String::new();
        let mut closed_placeholder = false;
        while let Ok(ev) = events.try_recv() {
            if ev["type"] == "PTY_DATA" {
                terminal_text.push_str(ev["data"].as_str().unwrap_or_default());
            } else if ev["type"] == "MESSAGE_UPDATED"
                && ev["message"]["content"] == json!(expected)
                && ev["message"]["streaming"] == json!(false)
            {
                closed_placeholder = true;
            }
        }
        assert!(
            terminal_text.contains(&format!("[主控没有启动]\x1b[0m {expected}")),
            "terminal must report exact failure reason: {terminal_text:?}"
        );
        assert!(closed_placeholder, "MESSAGE_UPDATED must close placeholder with streaming=false");

        let _ = std::fs::remove_file(&locks_dir);
    }

    /// Lexes Rust source text, stripping comments, string/char literals, and individual
    /// `#[cfg(test)]` items (resuming scanning immediately after the `#[cfg(test)]` item ends so
    /// production code written after a `#[cfg(test)]` helper is NEVER skipped).
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Tok {
        Ident(String),
        ColonColon,
        Punct(char),
    }

    fn lex_production_tokens(src: &str) -> Vec<Tok> {
        let bytes = src.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut tokens = Vec::new();

        let skip_ws_and_comments = |idx: &mut usize| {
            while *idx < len {
                let b = bytes[*idx];
                if b.is_ascii_whitespace() {
                    *idx += 1;
                } else if *idx + 1 < len && b == b'/' && bytes[*idx + 1] == b'/' {
                    *idx += 2;
                    while *idx < len && bytes[*idx] != b'\n' {
                        *idx += 1;
                    }
                } else if *idx + 1 < len && b == b'/' && bytes[*idx + 1] == b'*' {
                    *idx += 2;
                    let mut depth = 1usize;
                    while *idx + 1 < len && depth > 0 {
                        if bytes[*idx] == b'/' && bytes[*idx + 1] == b'*' {
                            depth += 1;
                            *idx += 2;
                        } else if bytes[*idx] == b'*' && bytes[*idx + 1] == b'/' {
                            depth -= 1;
                            *idx += 2;
                        } else {
                            *idx += 1;
                        }
                    }
                } else {
                    break;
                }
            }
        };

        let skip_string_or_char = |idx: &mut usize| -> bool {
            let b = bytes[*idx];
            // Raw string `r"..."` or `r#"..."#` (or `br"..."`)
            if b == b'r' || (b == b'b' && *idx + 1 < len && bytes[*idx + 1] == b'r') {
                let mut j = *idx + if b == b'b' { 2 } else { 1 };
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    j += 1;
                    while j < len {
                        if bytes[j] == b'"' {
                            let mut h = 0usize;
                            while j + 1 + h < len && h < hashes && bytes[j + 1 + h] == b'#' {
                                h += 1;
                            }
                            if h == hashes {
                                *idx = j + 1 + h;
                                return true;
                            }
                        }
                        j += 1;
                    }
                    *idx = len;
                    return true;
                }
            }
            if b == b'"' {
                *idx += 1;
                while *idx < len {
                    if bytes[*idx] == b'\\' {
                        *idx = (*idx + 2).min(len);
                    } else if bytes[*idx] == b'"' {
                        *idx += 1;
                        break;
                    } else {
                        *idx += 1;
                    }
                }
                return true;
            }
            if b == b'\'' {
                // Distinguish char literal `'a'` / `'\n'` from lifetime `'a`.
                if *idx + 2 < len && bytes[*idx + 1] == b'\\' {
                    let mut j = *idx + 2;
                    while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' {
                        j += 1;
                    }
                    if j < len && bytes[j] == b'\'' {
                        *idx = j + 1;
                        return true;
                    }
                } else if *idx + 2 < len && bytes[*idx + 2] == b'\'' {
                    *idx += 3;
                    return true;
                }
            }
            false
        };

        let skip_balanced = |idx: &mut usize, open: u8, close: u8| {
            let mut depth = 0usize;
            while *idx < len {
                skip_ws_and_comments(idx);
                if *idx >= len {
                    break;
                }
                if skip_string_or_char(idx) {
                    continue;
                }
                let ch = bytes[*idx];
                *idx += 1;
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
            }
        };

        let skip_cfg_test_item = |idx: &mut usize| {
            // Skip any following attributes `#[...]` attached to the same test item.
            loop {
                skip_ws_and_comments(idx);
                if *idx + 1 < len && bytes[*idx] == b'#' && bytes[*idx + 1] == b'[' {
                    *idx += 1;
                    skip_balanced(idx, b'[', b']');
                } else {
                    break;
                }
            }
            // Skip the item itself until its terminating `;` or closing `}` at brace depth 0.
            let mut brace_depth = 0usize;
            let mut paren_depth = 0usize;
            while *idx < len {
                skip_ws_and_comments(idx);
                if *idx >= len {
                    break;
                }
                if skip_string_or_char(idx) {
                    continue;
                }
                let ch = bytes[*idx];
                *idx += 1;
                match ch {
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'{' => brace_depth += 1,
                    b'}' => {
                        brace_depth = brace_depth.saturating_sub(1);
                        if brace_depth == 0 && paren_depth == 0 {
                            break;
                        }
                    }
                    b';' if brace_depth == 0 && paren_depth == 0 => break,
                    _ => {}
                }
            }
        };

        while i < len {
            skip_ws_and_comments(&mut i);
            if i >= len {
                break;
            }
            if skip_string_or_char(&mut i) {
                continue;
            }
            // Check for `#[cfg(test)]` or `#[cfg(all(test, ...))]` attribute.
            if i + 1 < len && bytes[i] == b'#' && bytes[i + 1] == b'[' {
                let start = i;
                i += 1;
                skip_balanced(&mut i, b'[', b']');
                let attr_compact: String = src[start..i].chars().filter(|c| !c.is_whitespace()).collect();
                if attr_compact == "#[cfg(test)]"
                    || (attr_compact.starts_with("#[cfg(all(")
                        && (attr_compact.contains("(test,") || attr_compact.contains(",test)") || attr_compact.contains(",test,")))
                {
                    skip_cfg_test_item(&mut i);
                }
                continue;
            }
            let b = bytes[i];
            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(Tok::Ident(src[start..i].to_string()));
            } else if i + 1 < len && b == b':' && bytes[i + 1] == b':' {
                tokens.push(Tok::ColonColon);
                i += 2;
            } else {
                tokens.push(Tok::Punct(b as char));
                i += 1;
            }
        }
        tokens
    }

    /// Scans `(rel_path, source_text)` pairs for any violation of the single-HTTP-kernel-entry
    /// premise for `direct::run_cli` / `direct::reply`.
    /// Catches: alias imports (`use ...::direct::{reply as r}`), whitespace/newline before `(`,
    /// re-exports (`pub use direct::reply as d_reply`), the module under another name (`direct as d`,
    /// `direct::{self as d}`), and production code after `#[cfg(test)]`.
    fn scan_direct_cli_reachability(files: &[(&str, &str)]) -> Vec<String> {
        let mut violations = Vec::new();
        let allowed_direct_callers = ["orchestrator/chat.rs", "orchestrator/compact.rs", "orchestrator/direct.rs"];

        for &(rel, content) in files {
            if rel.ends_with("_tests.rs") || rel.ends_with("/tests.rs") || rel == "tests.rs" {
                continue;
            }
            let tokens = lex_production_tokens(content);
            let allowed = allowed_direct_callers.contains(&rel);
            let is_mcp = rel.starts_with("mcp/");

            for (idx, tok) in tokens.iter().enumerate() {
                if !allowed {
                    // Any reference to `run_cli` outside the allowlist (call with spaces/newlines,
                    // `use`, `pub use`, alias import, etc.) is forbidden.
                    if matches!(tok, Tok::Ident(name) if name == "run_cli") {
                        violations.push(format!("{rel}: forbidden `run_cli` reference"));
                    }
                    // Any module alias import/re-export of `direct` (`use ...::direct as d`,
                    // `use ...::orchestrator::{direct as d}`, `use super::direct as d`,
                    // `pub use direct as d`) outside the allowlist is forbidden.
                    if matches!(tok, Tok::Ident(name) if name == "direct")
                        && matches!(tokens.get(idx + 1), Some(Tok::Ident(kw)) if kw == "as")
                    {
                        violations.push(format!("{rel}: forbidden `direct as` module alias import/re-export"));
                    }
                    // Any `direct :: reply`, `direct :: *`, or `direct :: { ... reply / run_cli ... }`
                    // outside the allowlist (including re-exports in `orchestrator/mod.rs`).
                    if matches!(tok, Tok::Ident(name) if name == "direct") && matches!(tokens.get(idx + 1), Some(Tok::ColonColon)) {
                        match tokens.get(idx + 2) {
                            Some(Tok::Ident(name)) if name == "reply" || name == "run_cli" => {
                                violations.push(format!("{rel}: forbidden `direct::{name}` reference"));
                            }
                            Some(Tok::Punct('*')) => {
                                violations.push(format!("{rel}: forbidden `direct::*` wildcard import/re-export"));
                            }
                            Some(Tok::Punct('{')) => {
                                let mut depth = 0usize;
                                for (at, t) in tokens.iter().enumerate().skip(idx + 2) {
                                    match t {
                                        Tok::Punct('{') => depth += 1,
                                        Tok::Punct('}') => {
                                            depth = depth.saturating_sub(1);
                                            if depth == 0 {
                                                break;
                                            }
                                        }
                                        Tok::Ident(name)
                                            if name == "self" && matches!(tokens.get(at + 1), Some(Tok::Ident(kw)) if kw == "as") =>
                                        {
                                            violations.push(format!("{rel}: forbidden `direct::{{self as ...}}` module alias"));
                                        }
                                        Tok::Ident(name) if name == "reply" || name == "run_cli" => {
                                            violations.push(format!("{rel}: forbidden `direct::{{...{name}...}}` import/re-export"));
                                        }
                                        Tok::Punct('*') => {
                                            violations.push(format!("{rel}: forbidden `direct::{{*}}` wildcard"));
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if is_mcp {
                    if matches!(tok, Tok::Ident(name) if matches!(name.as_str(), "spawn_directive" | "run_cli")) {
                        violations.push(format!(
                            "{rel}: forbidden MCP reference to `{}`",
                            match tok {
                                Tok::Ident(n) => n.as_str(),
                                _ => "",
                            }
                        ));
                    }
                    if matches!(tok, Tok::Ident(name) if matches!(name.as_str(), "direct" | "compact" | "chat"))
                        && matches!(tokens.get(idx + 1), Some(Tok::ColonColon))
                    {
                        violations.push(format!(
                            "{rel}: forbidden MCP module reference `{}::`",
                            match tok {
                                Tok::Ident(n) => n.as_str(),
                                _ => "",
                            }
                        ));
                    }
                    if matches!(tok, Tok::Ident(name) if name == "orchestrator")
                        && matches!(tokens.get(idx + 1), Some(Tok::ColonColon))
                        && matches!(tokens.get(idx + 2), Some(Tok::Punct('{')))
                    {
                        let mut depth = 0usize;
                        for t in &tokens[idx + 2..] {
                            match t {
                                Tok::Punct('{') => depth += 1,
                                Tok::Punct('}') => {
                                    depth = depth.saturating_sub(1);
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                Tok::Ident(name) if matches!(name.as_str(), "direct" | "compact" | "chat") => {
                                    violations.push(format!("{rel}: forbidden MCP `orchestrator::{{{name}}}` import"));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        violations.sort();
        violations.dedup();
        violations
    }

    /// Q4 premise guard: Only the HTTP main kernel (guarded by `instance_lock::acquire`) can ever
    /// reach `direct::run_cli`; `--mcp-stdio` mode (`mcp/`) and all non-HTTP entry points cannot.
    #[test]
    fn only_http_kernel_can_reach_direct_run_cli_not_mcp_stdio() {
        let src_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src_root.clone()];
        let mut collected: Vec<(String, String)> = Vec::new();

        while let Some(dir) = stack.pop() {
            let mut entries: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let rel = path.strip_prefix(&src_root).unwrap().to_string_lossy().replace('\\', "/");
                let content = std::fs::read_to_string(&path).unwrap();
                collected.push((rel, content));
            }
        }
        let borrowed: Vec<(&str, &str)> = collected.iter().map(|(r, c)| (r.as_str(), c.as_str())).collect();
        let violations = scan_direct_cli_reachability(&borrowed);
        assert!(violations.is_empty(), "direct::run_cli / direct::reply reachability violations: {violations:?}");

        // Also verify `main.rs` only runs `mcp::serve` under `args.mcp_stdio` and acquires the
        // single-instance lock for HTTP mode.
        let main_rs = std::fs::read_to_string(src_root.join("main.rs")).unwrap();
        assert!(main_rs.contains("if args.mcp_stdio"), "main.rs must branch on args.mcp_stdio");
        assert!(main_rs.contains("instance_lock::acquire(&data_dir)"), "HTTP mode must acquire instance_lock");
    }

    #[test]
    fn scan_guard_catches_all_four_bypasses_and_has_no_false_positives() {
        // Bypass 1: alias import (`use crate::orchestrator::direct::{reply as r}; r(...)`).
        let v1 = scan_direct_cli_reachability(&[(
            "routes.rs",
            "use crate::orchestrator::direct::{reply as r};\npub async fn sneaky() { r(state, ask).await; }\n",
        )]);
        assert!(!v1.is_empty(), "bypass 1 (alias import) must be flagged");

        // Bypass 2: whitespace / newline between function name and `(`.
        let v2a =
            scan_direct_cli_reachability(&[("orchestrator/other.rs", "pub async fn sneaky() { run_cli (\n  state, id\n).await; }\n")]);
        let v2b =
            scan_direct_cli_reachability(&[("orchestrator/other.rs", "pub async fn sneaky() { direct :: reply\n(state, ask).await; }\n")]);
        assert!(!v2a.is_empty() && !v2b.is_empty(), "bypass 2 (space/newline before paren) must be flagged: {v2a:?} {v2b:?}");

        // Bypass 3: re-export via `orchestrator/mod.rs` (`pub use direct::reply as d_reply;`).
        let v3 = scan_direct_cli_reachability(&[
            ("orchestrator/mod.rs", "pub mod direct;\npub use direct::reply as d_reply;\n"),
            ("mcp/tools.rs", "pub async fn sneaky() { crate::orchestrator::d_reply(state, ask).await; }\n"),
        ]);
        assert!(!v3.is_empty(), "bypass 3 (re-export in orchestrator/mod.rs) must be flagged");

        // Bypass 4: production code written AFTER a `#[cfg(test)]` helper item.
        let v4 = scan_direct_cli_reachability(&[(
            "routes.rs",
            "#[cfg(test)]\nfn test_helper() { let _ = 1; }\npub async fn prod_after_cfg_test() { crate::orchestrator::direct::reply(state, ask).await; }\n",
        )]);
        assert!(!v4.is_empty(), "bypass 4 (production code after #[cfg(test)]) must be flagged");

        // Bypass 5: the module under another name; every spelling has to be caught by itself.
        let aliased = [
            ("routes.rs", "use crate::orchestrator::direct as d;"),
            ("routes.rs", "use crate::orchestrator::{direct as d};"),
            ("routes.rs", "use crate::{db, orchestrator::{chat, direct as d}};"),
            ("orchestrator/other.rs", "use super::direct as d;"),
            ("orchestrator/other.rs", "use super::{direct\n  as d};"),
            ("orchestrator/mod.rs", "pub mod direct;\npub use direct as d;"),
            ("routes.rs", "use crate::orchestrator::r#direct as d;"),
            ("routes.rs", "use crate::orchestrator::direct::{self as d};"),
            ("routes.rs", "use crate::orchestrator::direct::{Ask, self as d};"),
            ("mcp/tools.rs", "use crate::orchestrator::direct as d;"),
        ];
        let missed: Vec<_> = aliased
            .iter()
            .filter(|(rel, import)| {
                let source = format!("{import}\npub async fn sneaky() {{ d::reply(state, ask).await; }}\n");
                scan_direct_cli_reachability(&[(rel, &source)]).is_empty()
            })
            .collect();
        assert!(missed.is_empty(), "bypass 5 (module alias) must be flagged: {missed:?}");

        // Non-false-positive 1: allowlisted `orchestrator/chat.rs` calling `direct::reply`, plus
        // another file calling `direct::run_cli` strictly inside `#[cfg(test)] mod tests { ... }`.
        let ok1 = scan_direct_cli_reachability(&[
            ("orchestrator/chat.rs", "pub async fn ok() { super::direct::reply(state, ask).await; }\n"),
            (
                "routes.rs",
                "pub fn prod() {}\n#[cfg(test)]\nmod tests {\n    fn t() { crate::orchestrator::direct::run_cli(s, id, exe, args, live, usage); }\n}\n",
            ),
        ]);
        assert!(ok1.is_empty(), "non-false-positive 1 must pass: {ok1:?}");

        // Non-false-positive 2: comments, string literals, and unrelated `other::reply()`.
        let ok2 = scan_direct_cli_reachability(&[(
            "mcp/tools.rs",
            "// direct::reply and run_cli() in comment\nconst DOC: &str = \"direct::run_cli()\";\npub fn ok() { other::reply(); }\n",
        )]);
        assert!(ok2.is_empty(), "non-false-positive 2 must pass: {ok2:?}");
    }
}

#[cfg(test)]
#[path = "direct_stdin_tests.rs"]
pub(crate) mod stdin_tests;
