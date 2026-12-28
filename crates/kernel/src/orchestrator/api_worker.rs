//! Workers that are API models (`executeApiWorker` of ops-workers.ts): the member's provider gets
//! the worker prompt and the answer goes to the thread's log and the receipt.
//!
//! `execute` is called first thing in `worker.rs`'s `execute`; it declines every agent whose kind
//! is not `api`, so those take the CLI path.
//!
//! Differences from the TypeScript kernel (each one on purpose):
//! - the model is the one of the place the user agreed to (`lineup.rs`), where the thinking level has had
//!   its say already; nothing here chooses one;
//! - the answer is read in one piece, not streamed (planning ruling 10): the log and the terminal
//!   get it once it is complete, and the run's feedback message gets no live preview of it;
//! - attachments and the providers' extended-thinking options are not sent, as for the API planner
//!   (`api_model.rs`);
//! - an answer cut off by the output limit fails the attempt instead of passing as complete;
//! - the call has the worker time limit (`workerTimeoutSeconds`) and stops when it runs out;
//! - a provider's error text reaches the log cut to 300 characters, without control characters
//!   and with anything that looks like a key masked.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::api_model::describe;
use super::complexity::Level;
use super::lineup::Pinned;
use super::receipt::{Exit, prompt};
use super::text::{ThinkingFilter, js_head, js_tail, strip_ansi_and_control};
use super::worker::{Job, PromptInput, Runtime};
use crate::error::ApiResult;
use crate::provider_retry::{Finish, Policy};
use crate::providers::call::{self, CallError, ChatRequest, Completion, Kind};
use crate::repo;
use crate::secret::SecretBox;
use crate::server::Shared;

/// Output limit of a worker's answer (the API planner's limit).
const MAX_OUTPUT_TOKENS: u32 = 8192;
/// `runtime.assistantOutput` keeps the last 32 000 characters.
const ANSWER_CHARS: usize = 32_000;
/// The most of an answer written to the log in one piece (the thread log keeps 40 000).
const LOG_PIECE_CHARS: usize = 40_000;
/// The call's own limit when the policy sets none (`workerTimeoutSeconds` = 0).
const DEFAULT_LIMIT: Duration = Duration::from_secs(600);
/// The provider call gives up a little after the worker limit, so the limit is what stops it.
const CALL_GRACE: Duration = Duration::from_secs(5);
/// The most of a provider's error text shown.
const ERROR_BODY_CHARS: usize = 300;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn text<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a str> {
    v.and_then(|v| v[key].as_str()).filter(|s| !s.is_empty())
}

/// Where a member's request goes and with which key. It names no model: that one comes with the place the
/// user agreed to.
struct Service {
    agent_id: String,
    provider_id: String,
    name: String,
    kind: Kind,
    base_url: String,
    api_key: String,
    system: String,
}

/// The custom agent's system prompt, else the default one of `executeApiWorker`.
fn system_prompt(agent: &Value, custom: Option<&Value>) -> String {
    match text(custom, "systemPrompt") {
        Some(own) => own.to_string(),
        None => format!(
            "你是 {}（{}）。请严格按照任务规范输出高质量实现方案、代码补丁与验收总结。",
            s(agent, "displayName"),
            agent["roleTag"].as_str().unwrap_or("工程师")
        ),
    }
}

/// The member's service of the place agreed to (key opened); `None` when it or its key is missing.
fn resolve(conn: &Connection, secrets: &SecretBox, agent: &Value, pinned: &Pinned) -> ApiResult<Option<Service>> {
    let id = s(agent, "id");
    let custom = repo::get_custom_agent(conn, id)?;
    let Some(provider_id) = pinned.provider() else { return Ok(None) };
    let Some(provider) = repo::provider_with_key(conn, secrets, provider_id)? else { return Ok(None) };
    let api_key = provider["apiKey"].as_str().unwrap_or_default().to_string();
    if api_key.is_empty() {
        return Ok(None);
    }
    Ok(Some(Service {
        agent_id: id.to_string(),
        provider_id: provider_id.to_string(),
        name: s(&provider, "name").to_string(),
        kind: Kind::of(s(&provider, "type")),
        base_url: s(&provider, "baseUrl").to_string(),
        api_key,
        system: system_prompt(agent, custom.as_ref()),
    }))
}

/// The model of a request: only [`Told::by`] makes one, from the place the user agreed to.
struct Told<'a>(&'a str);

impl<'a> Told<'a> {
    fn by(pinned: &'a Pinned) -> Option<Told<'a>> {
        pinned.model().map(Told)
    }
}

/// How one call ended.
#[derive(Debug)]
enum Outcome {
    Answer(Completion),
    Failed(CallError),
    TimedOut,
    Aborted,
}

/// One call to the provider within `limit`, given up when `abort` turns true. Dropping the request
/// closes its connection.
async fn call(service: &Service, model: &Told<'_>, prompt: &str, limit: Duration, abort: &watch::Sender<bool>) -> Outcome {
    let policy = Policy { total_timeout: limit + CALL_GRACE, connect_timeout: limit.min(Duration::from_secs(10)), ..Policy::default() };
    let request = ChatRequest {
        kind: service.kind,
        base_url: &service.base_url,
        api_key: &service.api_key,
        model: model.0,
        system: Some(&service.system),
        prompt,
        max_tokens: MAX_OUTPUT_TOKENS,
    };
    let mut stop = abort.subscribe();
    if *stop.borrow() {
        return Outcome::Aborted;
    }
    tokio::select! {
        result = call::complete(&request, &policy) => match result {
            Ok(done) => Outcome::Answer(done),
            Err(error) => Outcome::Failed(error),
        },
        _ = tokio::time::sleep(limit) => Outcome::TimedOut,
        _ = stop.wait_for(|a| *a) => Outcome::Aborted,
    }
}

/// A provider's failure in the user's words: the kind of failure, then the provider's own error
/// text cut short, on one line, without control characters and with keys masked.
fn failure_text(error: &CallError, api_key: &str) -> String {
    let reason = describe(error);
    let CallError::Status { body, .. } = error else { return reason };
    let flat: String = strip_ansi_and_control(body)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let detail = crate::logging::redact(js_head(&flat, ERROR_BODY_CHARS), &[api_key.to_string()]);
    if detail.is_empty() { reason } else { format!("{reason} {detail}") }
}

/// The answer without think blocks, its last 32 000 characters (`runtime.assistantOutput`).
fn answer_text(raw: &str) -> String {
    let mut filter = ThinkingFilter::default();
    let mut clean = filter.feed(raw);
    clean.push_str(&filter.flush());
    js_tail(&clean, ANSWER_CHARS).to_string()
}

/// The line `resolveAdaptiveApiModel` reports: the card said the same.
fn switch_line(level: Level, from: &str, to: &str) -> String {
    let reason = if level == Level::High { "深度思考已自动升级模型" } else { "快速响应已自动切换轻量模型" };
    format!("\x1b[35m[模型自适应切换]\x1b[0m {reason}：{from} → {to}\r\n\r\n")
}

/// Runs the attempt when the agent is an API model; `None` leaves it to the CLI path.
pub async fn execute(
    state: &Shared,
    rt: &Arc<Runtime>,
    job: &Job,
    thread: &Value,
    _dir: &str,
    timeout_s: i64,
    input: &PromptInput,
) -> Option<Exit> {
    if job.agent["kind"] != "api" {
        return None;
    }
    Some(run(state, rt, job, thread, timeout_s, input).await)
}

/// `executeApiWorker`.
async fn run(state: &Shared, rt: &Arc<Runtime>, job: &Job, thread: &Value, timeout_s: i64, input: &PromptInput) -> Exit {
    let (agent, pinned, secrets) = (job.agent.clone(), job.pinned.clone(), state.secrets.clone());
    let resolved = state.db.call(move |conn| resolve(conn, &secrets, &agent, &pinned)).await.ok().flatten();
    let (Some(service), Some(model)) = (resolved, Told::by(&job.pinned)) else {
        rt.append(state, "\x1b[31m[配置缺失]\x1b[0m 未找到有效第三方服务商或 API Key，请在右上角 ⚙️ 设置中配置。\r\n");
        rt.refuse(format!("{} 缺少有效的 API Key 或服务商配置，请在设置中补上", job.agent["displayName"].as_str().unwrap_or("这个成员")));
        return Exit { code: Some(1), timed_out: false, started: false };
    };
    let level = job.level;
    let system = service.system.clone();
    let policy = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    let preface = policy["workerDispatchPreface"].as_str().unwrap_or_default();
    let text = prompt(thread, &job.task, level, preface, input.revision, &input.blocks);
    super::usage::dispatched(state, job, thread, &text, Some(&system), input).await;
    super::usage::worker_prompt(state, job, thread, &format!("{system}\n{text}")).await;
    rt.append(
        state,
        &format!(
            "\x1b[32m[API 推理]\x1b[0m 模型: {} ({})\r\n\x1b[36m[思考调度]\x1b[0m {} ({})\r\n\r\n",
            model.0,
            service.name,
            level.label(),
            level.as_str().to_uppercase()
        ),
    );
    if let Some(base) = job.pinned.instead_of() {
        rt.append(state, &switch_line(level, base, model.0));
    }
    if rt.aborted_by_user.load(Ordering::SeqCst) {
        super::usage::api_failed(state, job, thread).await;
        return Exit { code: Some(1), timed_out: false, started: false };
    }
    let limit = if timeout_s > 0 { Duration::from_secs(timeout_s as u64) } else { DEFAULT_LIMIT };
    super::usage::api_started(state, job, &service.provider_id, model.0);
    let outcome = call(&service, &model, &text, limit, &rt.abort).await;
    // `onTelemetry` for an answer; a call without one takes its prompt estimate back.
    match &outcome {
        Outcome::Answer(completion) => {
            super::usage::api_answered(state, job, thread, &super::api_model::usage_of(completion, &system, &text)).await;
        }
        _ => super::usage::api_failed(state, job, thread).await,
    }
    match outcome {
        Outcome::Answer(completion) if completion.finish != Finish::Truncated => {
            rt.append(state, js_tail(&completion.text.replace('\n', "\r\n"), LOG_PIECE_CHARS));
            super::live::set_assistant_text(&rt.thread_id, &answer_text(&completion.text));
            rt.append(state, "\r\n\r\n\x1b[32m[AgentOffice 执行完成]\x1b[0m\r\n");
            Exit { code: Some(0), timed_out: false, started: true }
        }
        Outcome::Answer(completion) => {
            rt.append(state, js_tail(&completion.text.replace('\n', "\r\n"), LOG_PIECE_CHARS));
            failed(state, rt, &service, model.0, "模型输出达到长度上限被截断，结果未采用。".into())
        }
        Outcome::Failed(error) => {
            let message = failure_text(&error, &service.api_key);
            failed(state, rt, &service, model.0, message)
        }
        Outcome::TimedOut => {
            // The receipt uses the structured `timed_out` flag and configured timeout; this line is for log display only.
            rt.append(
                state,
                &format!("\r\n\x1b[33m[超时保护]\x1b[0m 子 CLI 执行超过 {} 秒，安全收尾当前输出。（API 调用已停止）\r\n", limit.as_secs()),
            );
            Exit { code: Some(1), timed_out: true, started: true }
        }
        Outcome::Aborted => {
            rt.append(state, "\r\n\x1b[31m[API 调用失败]\x1b[0m 请求已取消。\r\n");
            Exit { code: Some(1), timed_out: false, started: true }
        }
    }
}

fn failed(state: &Shared, rt: &Runtime, service: &Service, model: &str, message: String) -> Exit {
    crate::logging::warn(
        "WORKER",
        "API 执行成员调用失败",
        json!({"thread": rt.thread_id, "agent": service.agent_id, "model": model, "reason": message}),
    );
    rt.append(state, &format!("\r\n\x1b[31m[API 调用失败]\x1b[0m {message}\r\n"));
    Exit { code: Some(1), timed_out: false, started: true }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::stub::{self, Reply};
    use crate::repo::{CustomAgentInput, ProviderInput};
    use crate::util;

    #[test]
    fn the_system_prompt_is_the_custom_agents_own_or_the_default() {
        let agent = json!({"displayName": "审阅员", "roleTag": "测试"});
        assert_eq!(system_prompt(&agent, Some(&json!({"systemPrompt": "只做审阅"}))), "只做审阅");
        assert_eq!(
            system_prompt(&agent, Some(&json!({"systemPrompt": ""}))),
            "你是 审阅员（测试）。请严格按照任务规范输出高质量实现方案、代码补丁与验收总结。"
        );
        assert_eq!(
            system_prompt(&json!({"displayName": "A"}), None),
            "你是 A（工程师）。请严格按照任务规范输出高质量实现方案、代码补丁与验收总结。"
        );
    }

    #[test]
    fn a_providers_error_text_is_cut_flattened_and_masked() {
        let key = "plain-provider-key-123456";
        let body = format!("bad key {key}\r\n\x1b[31mBearer abcdefghijkl\x1b[0m sk-0123456789abcdef\u{7}{}", "x".repeat(400));
        let error = CallError::Status { status: 401, body, reason: crate::provider_retry::GiveUp::Auth };
        let shown = failure_text(&error, key);
        assert!(shown.starts_with("服务商拒绝了密钥（HTTP 401），请检查 API Key。 bad key "), "{shown}");
        for secret in [key, "abcdefghijkl", "sk-0123456789abcdef"] {
            assert!(!shown.contains(secret), "{secret} leaked: {shown}");
        }
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(shown.chars().count() < 400, "cut short");
        let plain = CallError::Status { status: 500, body: String::new(), reason: crate::provider_retry::GiveUp::Attempts };
        assert_eq!(failure_text(&plain, key), "服务商返回 HTTP 500。");
        assert_eq!(failure_text(&CallError::Malformed, key), "服务商返回了无法识别的结果。");
    }

    #[test]
    fn the_answer_drops_think_blocks_and_keeps_its_tail() {
        assert_eq!(answer_text("<think>先想想</think>结论：完成"), "结论：完成");
        assert_eq!(answer_text("开头<thinking>未闭合"), "开头");
        let long = format!("{}尾", "长".repeat(ANSWER_CHARS + 10));
        let kept = answer_text(&long);
        assert_eq!(kept.chars().count(), ANSWER_CHARS);
        assert!(kept.ends_with('尾'));
    }

    #[test]
    fn the_switch_line_names_both_models() {
        assert!(switch_line(Level::High, "a", "b").contains("深度思考已自动升级模型：a → b"));
        assert!(switch_line(Level::Low, "a", "b").contains("快速响应已自动切换轻量模型：a → b"));
    }

    fn db() -> (util::TestConn, SecretBox) {
        let conn = util::test_conn("api-worker");
        let secrets = SecretBox::new(conn.dir().join("secret.key"));
        (conn, secrets)
    }

    fn provider(conn: &Connection, secrets: &SecretBox, key: &str, verified: bool) -> String {
        let input = ProviderInput {
            id: None,
            name: "假服务商".into(),
            kind: "openai-compatible".into(),
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: key.into(),
            models: Some(vec!["stub-model".into(), "other".into()]),
            selected_model: Some("stub-model".into()),
            is_verified: Some(verified),
        };
        repo::upsert_provider(conn, secrets, input).unwrap()["id"].as_str().unwrap().to_string()
    }

    fn custom(conn: &Connection, provider_id: &str, model: &str) -> Value {
        let input = CustomAgentInput {
            id: None,
            name: "apiworker".into(),
            display_name: "API 成员".into(),
            provider_id: provider_id.into(),
            model_id: model.into(),
            system_prompt: None,
            role_tag: Some("审阅".into()),
        };
        let mut agent = repo::upsert_custom_agent(conn, input).unwrap();
        agent["kind"] = json!("api");
        agent
    }

    #[test]
    fn a_member_resolves_to_its_provider_with_the_key_opened_or_not_at_all() {
        let (conn, secrets) = db();
        let pid = provider(&conn, &secrets, "sk-worker-key-0001", false);
        let agent = custom(&conn, &pid, "");
        let at = |provider: &str| Pinned::for_test(json!({"providerId": provider, "modelId": "stub-model"}));
        let service = resolve(&conn, &secrets, &agent, &at(&pid)).unwrap().unwrap();
        assert_eq!((service.api_key.as_str(), service.name.as_str()), ("sk-worker-key-0001", "假服务商"));
        assert_eq!(service.system, "你是 API 成员（审阅）。请严格按照任务规范输出高质量实现方案、代码补丁与验收总结。");
        // A verified provider without a key can be dispatched to, but the worker has nothing to send.
        let keyless = provider(&conn, &secrets, "", true);
        let agent = custom(&conn, &keyless, "stub-model");
        assert!(resolve(&conn, &secrets, &agent, &at(&keyless)).unwrap().is_none());
        // An unknown provider.
        assert!(resolve(&conn, &secrets, &agent, &at("nope")).unwrap().is_none());
    }

    fn target(base: &str) -> Service {
        Service {
            agent_id: "api_t".into(),
            provider_id: "prov_t".into(),
            kind: Kind::OpenAi,
            base_url: base.into(),
            api_key: "sk-worker-secret-key".into(),
            name: "假服务商".into(),
            system: "sys".into(),
        }
    }

    const ANSWER: &str =
        r#"{"choices":[{"message":{"content":"完成了"},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#;

    #[tokio::test]
    async fn one_call_answers_fails_runs_out_of_time_or_is_stopped() {
        let (abort, _) = watch::channel(false);
        let stub = stub::start(vec![Reply::json(200, ANSWER)]).await;
        let Outcome::Answer(done) = call(&target(&stub.base), &Told("m"), "任务", Duration::from_secs(20), &abort).await else {
            panic!("expected an answer")
        };
        assert_eq!(
            (done.text.as_str(), done.finish, done.prompt_tokens, done.completion_tokens),
            ("完成了", Finish::Complete, Some(7), Some(3))
        );
        let seen = stub.requests.lock().unwrap().clone();
        assert!(seen[0].starts_with("POST /v1/chat/completions") && seen[0].contains("任务") && seen[0].contains("sys"));
        assert!(seen[0].contains("Bearer sk-worker-secret-key"), "the key goes to the provider");

        let stub = stub::start(vec![Reply::json(401, r#"{"error":{"message":"bad key sk-worker-secret-key"}}"#)]).await;
        let Outcome::Failed(error) = call(&target(&stub.base), &Told("m"), "p", Duration::from_secs(20), &abort).await else {
            panic!("expected a failure")
        };
        let shown = failure_text(&error, "sk-worker-secret-key");
        assert!(shown.starts_with("服务商拒绝了密钥（HTTP 401）") && !shown.contains("sk-worker-secret-key"), "{shown}");

        let slow = stub::start(vec![Reply { delay_ms: 5_000, ..Reply::json(200, ANSWER) }]).await;
        let started = std::time::Instant::now();
        assert!(matches!(call(&target(&slow.base), &Told("m"), "p", Duration::from_millis(300), &abort).await, Outcome::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(4), "the limit stops the call");

        let stopper = abort.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = stopper.send(true);
        });
        let started = std::time::Instant::now();
        assert!(matches!(call(&target(&slow.base), &Told("m"), "p", Duration::from_secs(20), &abort).await, Outcome::Aborted));
        assert!(started.elapsed() < Duration::from_secs(4), "stopping ends the call");
        assert!(matches!(call(&target(&slow.base), &Told("m"), "p", Duration::from_secs(20), &abort).await, Outcome::Aborted));
    }

    #[tokio::test]
    async fn stopping_before_the_request_rolls_back_the_prompt_estimate() {
        let dir = util::test_dir("api-worker-abort-before-call");
        let opened = crate::db::open_database(&dir).unwrap();
        let hub = std::sync::Arc::new(crate::server::Hub::default());
        let state = std::sync::Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db: crate::db::Db::start(opened.conn),
            secrets: std::sync::Arc::new(SecretBox::new(dir.join("secret.key"))),
            hub: hub.clone(),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub)),
            installs: crate::install::Installs::default(),
            home: dir.clone(),
            data_dir: dir.clone(),
            workspace: dir.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(Vec::new()),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(&dir),
            skills: crate::skills::Library::open(&dir),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        });
        let secrets = state.secrets.clone();
        let agent = state
            .db
            .call(move |conn| {
                let pid = provider(conn, &secrets, "sk-worker-abort-0001", true);
                Ok(custom(conn, &pid, "stub-model"))
            })
            .await
            .unwrap();
        let agent_id = agent["id"].as_str().unwrap().to_string();
        let tid = "api-worker-pre-abort-thread";
        let job = Job {
            thread_id: tid.into(),
            task: json!({"id": "t1", "title": "审阅", "role": "design", "executionSpec": "请审阅项目结构。"}),
            agent: agent.clone(),
            pinned: Pinned::for_test(
                json!({"agentId": agent_id, "targetKind": "api", "providerId": agent["providerId"], "modelId": "stub-model"}),
            ),
            base: String::new(),
            level: Level::Medium,
        };
        let thread = json!({"id": tid, "sessionId": "s-abort", "title": "审阅"});
        let rt = std::sync::Arc::new(Runtime::test_runtime(tid, "s-abort"));
        rt.aborted_by_user.store(true, Ordering::SeqCst);
        let input = PromptInput {
            blocks: crate::orchestrator::worker_prompt::Blocks::default(),
            revision: false,
            workspace: dir.to_string_lossy().into_owned(),
            prerequisites_disabled: true,
        };
        let exit = execute(&state, &rt, &job, &thread, "", 30, &input).await.unwrap();
        assert_eq!((exit.code, exit.timed_out, exit.started), (Some(1), false, false));
        let quota = state.quotas.quota(&agent_id).unwrap();
        assert_eq!((quota["usedTokens"].as_u64(), quota["promptTokens"].as_u64().unwrap_or(0)), (Some(0), 0), "{quota}");
        let used = super::super::usage::thread_usage(tid).unwrap();
        assert_eq!((used.prompt, used.completion, used.used, used.source), (0, 0, 0, ""));
    }
}
