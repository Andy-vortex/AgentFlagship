//! The usage meter (model-quota-tracker.ts calls in ops-workers.ts and ops-planning.ts,
//! `recordWorkerDispatchTranscript` and `recordTelemetryMetric` of ops-context.ts).
//!
//! Worker threads: the prompt estimate of each attempt, the usage a CLI prints in its terminal
//! (codex and the CLIs without a stream parser) or its stream parser reports (`parsed_output`, fed
//! by `live.rs`), the call entry of the run's evidence, the telemetry row of each attempt and the
//! dispatch transcript. The functions are called from fixed points of `worker.rs`,
//! `worker_tap.rs` and `main.rs`.
//!
//! Planning: [`PlanMeter`] records the planner's prompt, streamed output, the provider's figures
//! and the planning telemetry row (`budget.rs`, `planner.rs`, `api_model.rs`).
//!
//! The per-thread usage the TypeScript kernel lays over `THREAD_UPDATED` (`threadUsageMap`:
//! `tokenSource`, `usedTokens`, `promptTokens`, `completionTokens`) is kept here; it reaches the
//! events through [`overlay_thread`], which the thread overlay of `managed.rs` calls (block K5).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use super::complexity::Level;
use super::receipt::Exit;
use super::text::estimate_tokens;
use super::worker::{Job, PromptInput};
use super::worker_tap::Worker;
use crate::accounting::{self, Counts};
use crate::quota::Telemetry;
use crate::repo::{self, TelemetryRow};
use crate::server::Shared;
use crate::util;

/// Token figures a structured CLI reported (`parsed.tokens` of the stream parsers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParsedTokens {
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub total: Option<i64>,
}

/// CLIs whose output a stream parser reads (claude, opencode and `STREAM_JSON_CLI_IDS`); the
/// others are metered from their raw terminal output (`ingestPtyChunk`).
pub fn structured_cli(agent: &str) -> bool {
    matches!(agent, "claude" | "opencode" | "antigravity" | "grok" | "cursor" | "codebuddy" | "gemini" | "qwen" | "kimi" | "copilot")
}

/// How often a running worker's usage refreshes the agent list (`lastQuotaBroadcastAt`).
const BROADCAST_EVERY: Duration = Duration::from_millis(600);
/// Threads whose usage is kept for the overlay (`pruneMapHead(threadUsageMap, 80)`).
const KEPT_THREADS: usize = 80;

/// The usage of one thread over all its attempts (`threadUsageMap`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadUsage {
    pub prompt: u64,
    pub completion: u64,
    pub used: u64,
    /// `estimated`, `mixed` or `cli`.
    pub source: &'static str,
}

/// The meter of a thread's running attempt.
#[derive(Debug, Clone, Default)]
struct Attempt {
    agent_id: String,
    agent_name: String,
    session_id: String,
    model: String,
    structured: bool,
    prompt_recorded: bool,
    prompt_est: u64,
    /// `cliEstCompletion`.
    est_completion: u64,
    /// The latest figures the stream reported while running (`measure` in `onData`).
    stream: Option<(Counts, &'static str)>,
    /// The totals read when the stream ended (`cliFinalAggTokens`).
    aggregate: Option<ParsedTokens>,
    static_prefix_tokens: i64,
    context_pack_tokens: i64,
    prefix_hash: String,
    last_broadcast: Option<Instant>,
    /// An API worker's attempt: its call is metered by `api_answered` / `api_failed`.
    api: bool,
    /// The unit rate of an API call (`snapshotRate`).
    rate: Option<Value>,
    /// The provider answered (`telemetryReconciled`).
    reconciled: bool,
    /// The thread's usage before this attempt (`prevThreadUsage`).
    before: ThreadUsage,
}

static ATTEMPTS: LazyLock<Mutex<HashMap<String, Attempt>>> = LazyLock::new(Mutex::default);
/// Thread usage, and the order threads were first metered in (oldest first).
type ThreadMap = (HashMap<String, ThreadUsage>, VecDeque<String>);

static THREADS: LazyLock<Mutex<ThreadMap>> = LazyLock::new(Mutex::default);

fn attempts() -> std::sync::MutexGuard<'static, HashMap<String, Attempt>> {
    ATTEMPTS.lock().unwrap_or_else(|p| p.into_inner())
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn update_thread_map(store: &mut ThreadMap, thread_id: &str, change: impl FnOnce(&ThreadUsage) -> ThreadUsage) {
    let (map, order) = store;
    let current = map.get(thread_id).cloned().unwrap_or_default();
    let next = change(&current);
    if map.insert(thread_id.to_string(), next).is_none() {
        order.push_back(thread_id.to_string());
        while order.len() > KEPT_THREADS {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    }
}

/// Changes a thread's usage (`threadUsageMap.set`).
fn update_thread_usage(thread_id: &str, change: impl FnOnce(&ThreadUsage) -> ThreadUsage) {
    let mut guard = THREADS.lock().unwrap_or_else(|p| p.into_inner());
    update_thread_map(&mut guard, thread_id, change);
}

/// The usage of a thread so far, if any attempt of it was metered.
pub fn thread_usage(thread_id: &str) -> Option<ThreadUsage> {
    THREADS.lock().unwrap_or_else(|p| p.into_inner()).0.get(thread_id).cloned()
}

/// Lays the thread's usage over a `ThreadNode` the way `emit` of ops-context.ts does for
/// `THREAD_UPDATED`. Called by `exit_confirm::overlay_thread`.
pub fn overlay_thread(thread: &mut Value) {
    let Some(usage) = thread["id"].as_str().and_then(thread_usage) else { return };
    if let Some(t) = thread.as_object_mut() {
        if !usage.source.is_empty() {
            t.insert("tokenSource".into(), json!(usage.source));
        }
        t.insert("usedTokens".into(), json!(usage.used));
        t.insert("promptTokens".into(), json!(usage.prompt));
        t.insert("completionTokens".into(), json!(usage.completion));
    }
}

/// `broadcastAgentsUpdated(sessionId)`: the agent list as the session's supervisor sees it.
async fn agents_updated(state: &Shared, session_id: &str) {
    let _ = state.announce_agents_of(session_id).await;
}

/// The model a worker's attempt is counted under: the one it was started with, else the agent's quota model,
/// else its configured one (`cliEffectiveModel`).
fn counted_model(job: &Job) -> Option<String> {
    job.pinned
        .model()
        .or_else(|| job.agent["quota"]["modelId"].as_str())
        .or_else(|| job.agent["modelId"].as_str())
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

/// `createHash('sha256').update(prefix).digest('hex').slice(0, 16)`, empty for no prefix.
pub fn prefix_hash(prefix: &str) -> String {
    if prefix.is_empty() { String::new() } else { util::hex(&Sha256::digest(prefix.as_bytes()))[..16].to_string() }
}

/// The stable prefix of a worker prompt (`[staticPrefix, '---', dynamicSuffix]`): it ends with
/// the persona block, else the duty block, else the blueprint block, else the prerequisite hint,
/// when there is one.
fn worker_static_prefix<'a>(prompt: &'a str, input: &PromptInput) -> &'a str {
    const SEPARATOR: &str = "\n\n---\n\n";
    let b = &input.blocks;
    let tail = [&b.persona, &b.duty, &b.blueprint, &b.prerequisite_hint].into_iter().find(|b| !b.is_empty());
    if let Some(tail) = tail
        && let Some(i) = prompt.find(tail.as_str())
        && prompt[i + tail.len()..].starts_with(SEPARATOR)
    {
        return &prompt[..i + tail.len()];
    }
    prompt.split_once(SEPARATOR).map_or("", |(p, _)| p)
}

/// Raw terminal output of a worker (`ingestPtyChunk` and the estimate of unparsed CLIs). Runs on
/// the terminal's reader thread: async work goes through `worker_tap::spawn`.
pub fn on_worker_chunk(state: &Shared, worker: &Worker, data: &str) {
    let broadcast = {
        let mut all = attempts();
        let Some(attempt) = all.get_mut(&worker.thread_id) else { return };
        if attempt.structured {
            return;
        }
        let changed = state.quotas.ingest_pty_chunk(&attempt.agent_id, data);
        let out = estimate_tokens(data).max(0) as u64;
        if out > 0 {
            attempt.est_completion += out;
            update_thread_usage(&worker.thread_id, |cur| ThreadUsage {
                prompt: cur.prompt,
                completion: cur.completion + out,
                used: cur.used + out,
                source: if cur.source == "estimated" { "estimated" } else { "mixed" },
            });
        }
        changed && due(attempt)
    };
    if broadcast {
        let (state, session) = (state.clone(), worker.session_id.clone());
        super::worker_tap::spawn(async move { agents_updated(&state, &session).await });
    }
}

/// Whether the agent list may be refreshed now (at most every 600 ms per attempt).
fn due(attempt: &mut Attempt) -> bool {
    let now = Instant::now();
    if attempt.last_broadcast.is_some_and(|at| now.duration_since(at) < BROADCAST_EVERY) {
        return false;
    }
    attempt.last_broadcast = Some(now);
    true
}

/// What the live parser (`live.rs`) made of a structured CLI's output: the terminal text it
/// produced and the token figures it read (`recordStreamDeltaTokens`, `parsed.tokens`).
/// `aggregate` marks the totals read when the stream ends (`getAggregatedTokens`): they replace
/// the attempt's estimates in the quota (`reconcileApiTelemetry`).
#[allow(dead_code)] // Called by the stream parsers of block G3.
pub fn parsed_output(state: &Shared, worker: &Worker, terminal: &str, tokens: Option<ParsedTokens>, aggregate: bool) {
    let mut reconcile = None;
    let broadcast = {
        let mut all = attempts();
        let Some(attempt) = all.get_mut(&worker.thread_id) else { return };
        let model = Some(attempt.model.as_str()).filter(|m| !m.is_empty());
        if aggregate {
            let Some(tokens) = tokens else { return };
            attempt.aggregate = Some(tokens);
            let fallback = format!("{}-default", attempt.agent_id);
            let telemetry = Telemetry {
                prompt_tokens: tokens.input.map(|n| n.max(0) as u64),
                completion_tokens: tokens.output.map(|n| n.max(0) as u64),
                total_tokens: tokens.total.map(|n| n.max(0) as u64),
                ..Telemetry::default()
            };
            reconcile = Some((
                attempt.agent_id.clone(),
                model.unwrap_or(&fallback).to_string(),
                telemetry,
                attempt.prompt_est,
                attempt.est_completion,
            ));
            true
        } else {
            let mut changed = false;
            if !terminal.is_empty() {
                let est = state.quotas.record_stream_delta(&attempt.agent_id, terminal, model);
                if est > 0 {
                    attempt.est_completion += est;
                    changed = true;
                }
            }
            if let Some(tokens) = tokens
                && let Some(out) = tokens.output.filter(|o| *o != 0)
            {
                let source = if tokens.input.is_none() { "mixed" } else { "cli" };
                attempt.stream = Some((Counts { prompt_tokens: tokens.input, completion_tokens: Some(out), measurement: None }, source));
                let out = out.max(0) as u64;
                update_thread_usage(&worker.thread_id, |cur| {
                    let prompt = tokens.input.map_or(cur.prompt, |i| i.max(0) as u64);
                    ThreadUsage {
                        prompt,
                        completion: out,
                        used: tokens.total.map_or(prompt + out, |t| t.max(0) as u64),
                        source: if tokens.total.is_some() || tokens.input.is_some() { "cli" } else { "mixed" },
                    }
                });
                changed = true;
            }
            changed && due(attempt)
        }
    };
    if let Some((agent_id, model, telemetry, prompt_est, est_completion)) = reconcile {
        state.quotas.reconcile_telemetry(&agent_id, &model, &telemetry, prompt_est, est_completion);
    }
    if broadcast {
        let (state, session) = (state.clone(), worker.session_id.clone());
        super::worker_tap::spawn(async move { agents_updated(&state, &session).await });
    }
}

/// The thread's output is no longer tapped (`worker_tap::unregister`): a meter its attempt left
/// behind is dropped.
pub fn released(_state: &Shared, worker: &Worker) {
    attempts().remove(&worker.thread_id);
}

/// The prompt of one attempt was built (`recordPromptTokens`).
pub async fn worker_prompt(state: &Shared, job: &Job, thread: &Value, prompt: &str) {
    let agent = s(&job.agent, "id");
    let effective = counted_model(job);
    let est = state.quotas.record_prompt(agent, prompt, effective.as_deref());
    {
        let mut all = attempts();
        let attempt = all.entry(job.thread_id.clone()).or_default();
        attempt.agent_id = agent.to_string();
        attempt.agent_name = s(&job.agent, "displayName").to_string();
        attempt.session_id = s(thread, "sessionId").to_string();
        attempt.model = effective.clone().unwrap_or_default();
        attempt.structured = structured_cli(agent);
        attempt.prompt_recorded = true;
        attempt.prompt_est = est;
        attempt.before = thread_usage(&job.thread_id).unwrap_or_default();
        if attempt.prefix_hash.is_empty() && attempt.static_prefix_tokens == 0 {
            // Called without a transcript: the prefix is the part before the separator.
            let prefix = prompt.split_once("\n\n---\n\n").map_or("", |(p, _)| p);
            attempt.static_prefix_tokens = if prefix.is_empty() { 0 } else { estimate_tokens(prefix) };
            attempt.prefix_hash = prefix_hash(prefix);
        }
    }
    update_thread_usage(&job.thread_id, |cur| ThreadUsage {
        prompt: cur.prompt + est,
        completion: cur.completion,
        used: cur.used + est,
        source: if cur.used > 0 && cur.source != "estimated" { "mixed" } else { "estimated" },
    });
    agents_updated(state, s(thread, "sessionId")).await;
}

/// The dispatch transcript of one attempt (`recordWorkerDispatchTranscript`). `system_prompt` is
/// set for API workers only. Also records the attempt's thinking level and routed model
/// (`setAgentThinkingLevel` at dispatch) and the prompt's stable prefix for the telemetry row.
pub async fn dispatched(state: &Shared, job: &Job, thread: &Value, prompt: &str, system_prompt: Option<&str>, input: &PromptInput) {
    let agent_id = s(&job.agent, "id");
    state.quotas.set_thinking_level(agent_id, job.level.as_str(), job.pinned.reckoned());
    let prefix = worker_static_prefix(prompt, input);
    let pack = &input.blocks.context;
    {
        let mut all = attempts();
        let attempt = all.entry(job.thread_id.clone()).or_default();
        *attempt = Attempt::default();
        attempt.static_prefix_tokens = if prefix.is_empty() { 0 } else { estimate_tokens(prefix) };
        attempt.prefix_hash = prefix_hash(prefix);
        attempt.context_pack_tokens = if pack.starts_with("[任务精准上下文包") { estimate_tokens(pack) } else { 0 };
    }
    let session_id = s(thread, "sessionId").to_string();
    let sid = session_id.clone();
    let session = state.db.call(move |conn| repo::get_session(conn, &sid)).await.ok().flatten();
    let supervisor = session.as_ref().and_then(|s| s["supervisorAgentId"].as_str()).unwrap_or("claude").to_string();
    let agents = state.agents(Some(supervisor.clone())).await.unwrap_or_default();
    let supervisor_name = super::plans::display_name(&agents, &supervisor);
    let skills: Vec<String> = if job.level != Level::Low && !input.prerequisites_disabled {
        let run = state.orchestrator.registry().run_id_of_thread(&job.thread_id).unwrap_or_default();
        let all = super::skill_use::member_skills(state, &input.workspace, agent_id, Some(run)).await;
        super::skill_use::prerequisites(&all, super::skill_use::Role::Worker).into_iter().map(|k| k.name).collect()
    } else {
        Vec::new()
    };
    let task_id = s(&job.task, "id").to_string();
    let locked = match state.orchestrator.registry().run_of_thread(&job.thread_id) {
        Some((run, _)) => run.lock().await.locks.contains_key(&task_id),
        None => false,
    };
    let model = counted_model(job).unwrap_or_else(|| "default-model".into());
    let mut item = Map::new();
    item.insert("sessionId".into(), json!(session_id));
    item.insert("threadId".into(), json!(job.thread_id));
    item.insert("timestamp".into(), json!(util::now_ms()));
    item.insert("supervisorId".into(), json!(supervisor));
    item.insert("supervisorName".into(), json!(supervisor_name));
    item.insert("workerAgentId".into(), json!(agent_id));
    item.insert("workerAgentName".into(), job.agent["displayName"].clone());
    item.insert("modelId".into(), json!(model));
    if let Some(stage) = job.pinned.stage() {
        item.insert("routeStage".into(), json!(stage));
    }
    item.insert("taskTitle".into(), thread["title"].clone());
    item.insert("dispatchedPrompt".into(), json!(prompt));
    if let Some(system) = system_prompt.filter(|p| !p.is_empty()) {
        item.insert("systemPrompt".into(), json!(system));
    }
    item.insert("prerequisiteSkills".into(), json!(skills));
    item.insert("isDirectMention".into(), json!(locked));
    let item = Value::Object(item);
    // A transcript that cannot be stored never stops the dispatch.
    if let Err(error) = state.db.call(move |conn| repo::add_dispatch_transcript(conn, &item)).await {
        crate::logging::warn("DISPATCH", "派单记录未保存", json!({"error": error.message}));
    }
}

/// The call entry of an attempt, before it joins the run's evidence (`meter` of
/// ops-lifecycle.ts). The worker already sets everything the TypeScript kernel sets here.
pub fn call_started(_call: &mut Value, _state: &Shared, _job: &Job, _thread: &Value) {}

/// The call entry once the attempt's process exited: input, output, source and model. Runs while
/// the run is locked.
pub fn call_finished(call: &mut Value, _state: &Shared, job: &Job, exit: &Exit, aborted: bool) {
    let all = attempts();
    let Some(attempt) = all.get(&job.thread_id) else { return };
    if attempt.prompt_recorded {
        call["input"] = json!(attempt.prompt_est);
        call["source"] = json!("estimated");
        call["model"] = json!(if attempt.model.is_empty() { "unknown" } else { attempt.model.as_str() });
    }
    accounting::set_rate(call, attempt.rate.clone());
    if let Some((counts, source)) = &attempt.stream {
        accounting::measure(call, counts, source);
    }
    // A stopped or timed-out attempt keeps what it measured while running.
    if aborted || exit.timed_out || !exit.started {
        return;
    }
    if let Some(agg) = attempt.aggregate {
        let source = if agg.input.is_some() && agg.output.is_some() { "cli" } else { "mixed" };
        accounting::measure(call, &Counts { prompt_tokens: agg.input, completion_tokens: agg.output, measurement: None }, source);
    }
    if call.get("output").is_none_or(Value::is_null) && attempt.est_completion > 0 {
        call["output"] = json!(attempt.est_completion);
    }
}

/// How long a planning waits for its usage rows before it goes on to store the plan.
const ROWS_WAIT: Duration = Duration::from_secs(1);

/// How long the end of an attempt waits for the terminal's exit event, which comes after its last
/// output (the process may be seen to exit before the terminal's reader has passed everything on).
const EXIT_EVENT_WAIT: Duration = Duration::from_secs(3);

/// `finalizeCliOutputs` of `onExit`: once the terminal's output is all through, the stream ends and
/// the totals it read reach the quota; the call entry then takes them (`measure` with
/// `cliFinalAggTokens`; [`measure_call`]).
async fn end_of_stream(state: &Shared, job: &Job, exit: &Exit, aborted: bool) {
    if exit.started && !aborted && !exit.timed_out && !state.orchestrator.shutting_down() {
        let deadline = Instant::now() + EXIT_EVENT_WAIT;
        while !super::live::exit_seen(&job.thread_id) && !state.orchestrator.shutting_down() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    super::live::end_stream(state, &job.thread_id);
}

async fn measure_call(state: &Shared, job: &Job, attempt_no: i64, agg: ParsedTokens) {
    let Some((run, _)) = state.orchestrator.registry().run_of_thread(&job.thread_id) else { return };
    let mut run = run.lock().await;
    let task = s(&job.task, "id").to_string();
    let call = run.evidence.get_mut("calls").and_then(Value::as_array_mut).and_then(|calls| {
        calls.iter_mut().rev().find(|c| c["role"] == "worker" && c["task"] == task.as_str() && c["attempt"] == attempt_no)
    });
    if let Some(call) = call {
        let source = if agg.input.is_some() && agg.output.is_some() { "cli" } else { "mixed" };
        accounting::measure(call, &Counts { prompt_tokens: agg.input, completion_tokens: agg.output, measurement: None }, source);
        if !run.feedback_emitted && !run.finalizing && !super::exit_confirm::is_shutdown_abandoned(state) {
            super::managed::persist_logged(state, &run, "RUNNING").await;
        }
    }
}

/// The telemetry row of an attempt on its way into the database.
pub type RowStored = std::pin::Pin<Box<dyn Future<Output = crate::error::ApiResult<()>> + Send>>;

/// One attempt ended: the telemetry row of phase `worker` or `rework` (not for an attempt that was
/// stopped, timed out or never started, as in the TypeScript kernel). The row is safe when this returns,
/// before the run is waited for or stored; [`attempt_finished`] does the rest.
pub async fn attempt_ended(state: &Shared, job: &Job, thread: &Value, attempt_no: i64, exit: &Exit, aborted: bool) -> Option<RowStored> {
    if super::exit_confirm::is_shutdown_abandoned(state) {
        return None;
    }
    end_of_stream(state, job, exit, aborted).await;
    if aborted || exit.timed_out || !exit.started || super::exit_confirm::is_shutdown_abandoned(state) {
        return None;
    }
    let all = attempts();
    // An API worker's row is written when its provider answers (`onTelemetry`), never at exit.
    let attempt = all.get(&job.thread_id).filter(|a| a.prompt_recorded && !a.api)?;
    let prompt = attempt.aggregate.and_then(|a| a.input).map_or(attempt.prompt_est as f64, |n| n as f64);
    let streamed = attempt.stream.as_ref().and_then(|(c, _)| c.completion_tokens);
    let completion = attempt.aggregate.and_then(|a| a.output).or(streamed).map_or(attempt.est_completion as f64, |n| n as f64);
    let row = TelemetryRow {
        session_id: s(thread, "sessionId").to_string(),
        thread_id: Some(job.thread_id.clone()),
        agent_id: attempt.agent_id.clone(),
        agent_name: attempt.agent_name.clone(),
        model_id: if attempt.model.is_empty() { "default-model".into() } else { attempt.model.clone() },
        phase: if attempt_no > 1 { "rework" } else { "worker" }.into(),
        attempt: attempt_no,
        prompt_tokens: prompt,
        completion_tokens: completion,
        static_prefix_tokens: attempt.static_prefix_tokens as f64,
        context_pack_tokens: attempt.context_pack_tokens as f64,
        prefix_hash: attempt.prefix_hash.clone(),
        ..TelemetryRow::default()
    };
    drop(all);
    Some(Box::pin(super::late::usage(state, row)))
}

/// After [`attempt_ended`]: the attempt's call entry takes the totals its output named.
pub async fn attempt_finished(state: &Shared, job: &Job, attempt_no: i64, exit: &Exit, aborted: bool, row: Option<RowStored>) {
    if super::exit_confirm::is_shutdown_abandoned(state) {
        return;
    }
    let Some(attempt) = attempts().remove(&job.thread_id) else { return };
    if let Some(agg) = attempt.aggregate.filter(|_| !aborted && !exit.timed_out && exit.started) {
        measure_call(state, job, attempt_no, agg).await;
    }
    let Some(row) = row else { return };
    if let Err(error) = row.await {
        crate::logging::warn("TELEMETRY", "用量遥测还没有保存，稍后再存", json!({"error": error.message}));
    }
    if super::exit_confirm::is_shutdown_abandoned(state) {
        return;
    }
    agents_updated(state, &attempt.session_id).await;
}

/// An API worker calls its provider with `model` (the adaptive choice): the call's model, its
/// unit rate and the agent's thinking level (`onEffectiveModel` of `executeApiWorker`).
pub fn api_started(state: &Shared, job: &Job, provider_id: &str, model: &str) {
    state.quotas.set_thinking_level(s(&job.agent, "id"), job.level.as_str(), Some(model));
    let mut all = attempts();
    let attempt = all.entry(job.thread_id.clone()).or_default();
    attempt.api = true;
    attempt.model = model.to_string();
    attempt.rate = accounting::snapshot_rate(Some(provider_id), model);
}

/// The provider answered an API worker (`onTelemetry`): the quota, the call entry and the
/// thread's usage take the provider's figures, and the attempt's telemetry row is written.
pub async fn api_answered(state: &Shared, job: &Job, thread: &Value, usage: &Telemetry) {
    let (reconcile, row) = {
        let mut all = attempts();
        let Some(attempt) = all.get_mut(&job.thread_id) else { return };
        attempt.reconciled = true;
        let (est_p, est_c) = (attempt.prompt_est, attempt.est_completion);
        let as_i64 = |n: Option<u64>| n.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
        let counts = Counts {
            prompt_tokens: as_i64(usage.prompt_tokens),
            completion_tokens: as_i64(usage.completion_tokens),
            measurement: usage.measurement.clone(),
        };
        attempt.stream = Some((counts, "estimated"));
        let reconcile = (attempt.agent_id.clone(), attempt.model.clone(), est_p, est_c);
        let prompt = usage.prompt_tokens.unwrap_or(est_p);
        let completion = usage.completion_tokens.unwrap_or(est_c);
        let total = usage.total_tokens.unwrap_or(prompt + completion);
        let reported: &'static str = match usage.measurement.as_deref() {
            Some("api") => "api",
            Some("mixed") => "mixed",
            _ => "estimated",
        };
        let before = attempt.before.clone();
        update_thread_usage(&job.thread_id, |cur| {
            let moved = |current: u64, by: i128| (current as i128 + by).max(0) as u64;
            ThreadUsage {
                prompt: moved(cur.prompt, prompt as i128 - est_p as i128),
                completion: moved(cur.completion, completion as i128 - est_c as i128),
                used: moved(cur.used, total as i128 - (est_p + est_c) as i128),
                source: if before.used > 0 && before.source != reported { "mixed" } else { reported },
            }
        });
        let row = TelemetryRow {
            session_id: s(thread, "sessionId").to_string(),
            thread_id: Some(job.thread_id.clone()),
            agent_id: attempt.agent_id.clone(),
            agent_name: attempt.agent_name.clone(),
            model_id: attempt.model.clone(),
            phase: if thread["attempt"].as_i64().unwrap_or(1) > 1 { "rework" } else { "worker" }.into(),
            attempt: thread["attempt"].as_i64().unwrap_or(1),
            prompt_tokens: prompt as f64,
            completion_tokens: completion as f64,
            cached_prompt_tokens: usage.cached_prompt_tokens.unwrap_or(0) as f64,
            static_prefix_tokens: attempt.static_prefix_tokens as f64,
            context_pack_tokens: attempt.context_pack_tokens as f64,
            prefix_hash: attempt.prefix_hash.clone(),
            ..TelemetryRow::default()
        };
        (reconcile, row)
    };
    state.quotas.reconcile_telemetry(&reconcile.0, &reconcile.1, usage, reconcile.2, reconcile.3);
    if let Err(error) = super::late::usage(state, row).await {
        crate::logging::warn("TELEMETRY", "用量遥测未保存", json!({"error": error.message}));
    }
    agents_updated(state, s(thread, "sessionId")).await;
}

/// An API worker's call failed, timed out or was stopped before any answer (`catch` of
/// `executeApiWorker`): the prompt estimate is taken back from the quota and the thread's usage.
pub async fn api_failed(state: &Shared, job: &Job, thread: &Value) {
    let (agent_id, model, est) = {
        let all = attempts();
        let Some(attempt) = all.get(&job.thread_id) else { return };
        if attempt.reconciled || attempt.est_completion > 0 || attempt.prompt_est == 0 {
            return;
        }
        let (est, before) = (attempt.prompt_est, attempt.before.source);
        update_thread_usage(&job.thread_id, |cur| ThreadUsage {
            prompt: cur.prompt.saturating_sub(est),
            completion: cur.completion,
            used: cur.used.saturating_sub(est),
            source: before,
        });
        (attempt.agent_id.clone(), attempt.model.clone(), est)
    };
    let zero = Telemetry { prompt_tokens: Some(0), completion_tokens: Some(0), total_tokens: Some(0), ..Telemetry::default() };
    state.quotas.reconcile_telemetry(&agent_id, &model, &zero, est, 0);
    agents_updated(state, s(thread, "sessionId")).await;
}

/// The kernel stops: usage not yet written is written now (`flushPersistence`).
pub async fn flush_on_exit(state: &Shared) {
    state.quotas.flush();
}

// ---------------------------------------------------------------------------------------------
// Planning

/// The stable prefix of a planning prompt: its token estimate and hash (`promptParts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptPrefix {
    pub tokens: i64,
    pub hash: String,
}

impl PromptPrefix {
    pub fn of(prefix: &str) -> PromptPrefix {
        PromptPrefix { tokens: if prefix.is_empty() { 0 } else { estimate_tokens(prefix) }, hash: prefix_hash(prefix) }
    }
}

/// The usage meter of one planning (or another supervisor call) in a session.
#[derive(Clone)]
pub struct PlanMeter {
    state: Shared,
    session_id: String,
    /// The usage rows that are being stored.
    rows: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// The refreshes of the agent list that were started.
    refreshes: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl PlanMeter {
    pub fn new(state: &Shared, session_id: &str) -> PlanMeter {
        PlanMeter { state: state.clone(), session_id: session_id.to_string(), refreshes: Arc::default(), rows: Arc::default() }
    }

    fn refresh_agents(&self) {
        let (state, session) = (self.state.clone(), self.session_id.clone());
        let refresh = tokio::spawn(async move { agents_updated(&state, &session).await });
        self.refreshes.lock().unwrap_or_else(|p| p.into_inner()).push(refresh);
    }

    /// Waits until every refresh started so far has been told, and a moment for the usage rows: they are
    /// safe, and the plan that was paid for with them is not yet.
    pub async fn told(&self) {
        let refreshes = std::mem::take(&mut *self.refreshes.lock().unwrap_or_else(|p| p.into_inner()));
        for refresh in refreshes {
            let _ = refresh.await;
        }
        let rows = std::mem::take(&mut *self.rows.lock().unwrap_or_else(|p| p.into_inner()));
        let all = async {
            for row in rows {
                let _ = row.await;
            }
        };
        let _ = tokio::time::timeout(ROWS_WAIT, all).await;
    }

    /// `recordPromptTokens`, then the agent list is refreshed.
    pub fn prompt(&self, agent: &str, text: &str, model: Option<&str>) -> u64 {
        let est = self.state.quotas.record_prompt(agent, text, model);
        self.refresh_agents();
        est
    }

    /// `recordStreamDeltaTokens`.
    pub fn stream(&self, agent: &str, text: &str, model: Option<&str>) -> u64 {
        self.state.quotas.record_stream_delta(agent, text, model)
    }

    /// `setAgentThinkingLevel`, then the agent list is refreshed.
    pub fn thinking(&self, agent: &str, level: &str, model: Option<&str>) {
        self.state.quotas.set_thinking_level(agent, level, model);
        self.refresh_agents();
    }

    /// `reconcileApiTelemetry`, then the agent list is refreshed.
    pub fn reconcile(&self, agent: &str, model: &str, telemetry: &Telemetry, est_prompt: u64, est_completion: u64) {
        self.state.quotas.reconcile_telemetry(agent, model, telemetry, est_prompt, est_completion);
        self.refresh_agents();
    }

    /// `recordTelemetryMetric` of phase `planning` for this session. It is kept when this returns; the
    /// planning, which has a time limit and can be stopped, does not wait for the database ([`Self::told`]
    /// does, after it).
    pub fn planning_row(&self, row: TelemetryRow) {
        let row = TelemetryRow { session_id: self.session_id.clone(), phase: "planning".into(), attempt: 1, ..row };
        let stored = super::late::usage(&self.state, row);
        let waits = tokio::spawn(async move {
            if let Err(error) = stored.await {
                crate::logging::warn("TELEMETRY", "用量遥测还没有保存，稍后再存", json!({"error": error.message}));
            }
        });
        self.rows.lock().unwrap_or_else(|p| p.into_inner()).push(waits);
    }
}

/// [`PlanMeter`] bound to the CLI that runs (the planner's or the reviewer's).
#[derive(Clone)]
pub struct CliMeter {
    pub plan: PlanMeter,
    pub agent: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::worker_prompt::Blocks;

    fn input(blueprint: &str, hint: &str) -> PromptInput {
        let blocks = Blocks {
            prerequisite_hint: hint.into(),
            blueprint: blueprint.into(),
            delivery_hint: String::new(),
            memory: String::new(),
            context: String::new(),
            attachments: String::new(),
            duty: String::new(),
            persona: String::new(),
        };
        PromptInput { blocks, revision: false, workspace: String::new(), prerequisites_disabled: false }
    }

    #[test]
    fn the_static_prefix_ends_with_its_last_block_even_when_a_block_has_a_rule() {
        let blueprint = "## 蓝图\n\n---\n\n红线";
        let prompt = format!("前言\n\n规则\n\n{blueprint}\n\n---\n\n任务标题: x");
        assert_eq!(worker_static_prefix(&prompt, &input(blueprint, "")), format!("前言\n\n规则\n\n{blueprint}"));
        assert_eq!(worker_static_prefix("规则\n\n---\n\n任务", &input("", "")), "规则");
        assert_eq!(worker_static_prefix("规则\n\n提示\n\n---\n\n任务", &input("", "提示")), "规则\n\n提示");
        // The duty block ends it, or stands before the tone.
        for (tone, ends_with) in [("", "[职责]\n一行"), ("[语气]\n一行", "[职责]\n一行\n\n[语气]\n一行")] {
            let mut input = input(blueprint, "提示");
            (input.blocks.duty, input.blocks.persona) = ("[职责]\n一行".into(), tone.into());
            let prompt = format!("前言\n\n提示\n\n{blueprint}\n\n{ends_with}\n\n---\n\n任务标题: x");
            assert_eq!(worker_static_prefix(&prompt, &input), format!("前言\n\n提示\n\n{blueprint}\n\n{ends_with}"));
        }
        assert_eq!(prefix_hash(""), "");
        assert_eq!(prefix_hash("abc"), "ba7816bf8f01cfea");
        assert_eq!(PromptPrefix::of("abcd"), PromptPrefix { tokens: 1, hash: prefix_hash("abcd") });
    }

    #[test]
    fn thread_usage_moves_from_estimates_to_reported_figures_and_is_bounded() {
        update_thread_usage("usage-t1", |c| ThreadUsage { prompt: c.prompt + 10, completion: 0, used: c.used + 10, source: "estimated" });
        update_thread_usage("usage-t1", |c| ThreadUsage { completion: c.completion + 5, used: c.used + 5, ..c.clone() });
        let mut thread = json!({"id": "usage-t1", "status": "RUNNING"});
        overlay_thread(&mut thread);
        assert_eq!(
            thread,
            json!({"id": "usage-t1", "status": "RUNNING", "tokenSource": "estimated", "usedTokens": 15, "promptTokens": 10, "completionTokens": 5})
        );
        let mut other = json!({"id": "usage-none"});
        overlay_thread(&mut other);
        assert_eq!(other, json!({"id": "usage-none"}));
        let mut store = ThreadMap::default();
        for i in 0..(KEPT_THREADS + 5) {
            update_thread_map(&mut store, &format!("usage-bulk-{i}"), |c| c.clone());
        }
        assert!(!store.0.contains_key("usage-bulk-0"));
        assert!(store.0.contains_key(&format!("usage-bulk-{}", KEPT_THREADS + 4)));
        assert!(store.0.len() <= KEPT_THREADS);
    }

    #[test]
    fn structured_clis_are_the_parsed_ones() {
        for id in ["claude", "opencode", "grok", "gemini", "copilot"] {
            assert!(structured_cli(id), "{id}");
        }
        for id in ["codex", "aider", "goose"] {
            assert!(!structured_cli(id), "{id}");
        }
    }

    fn test_state(tag: &str) -> Shared {
        let dir = util::test_dir(tag);
        let opened = crate::db::open_database(&dir).unwrap();
        let hub = std::sync::Arc::new(crate::server::Hub::default());
        std::sync::Arc::new(crate::server::AppState {
            access: crate::access::Access::new(0, false),
            db: crate::db::Db::start(opened.conn),
            secrets: std::sync::Arc::new(crate::secret::SecretBox::new(dir.join("secret.key"))),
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
        })
    }

    fn dummy_job(thread_id: &str, agent_id: &str) -> Job {
        Job {
            thread_id: thread_id.into(),
            task: json!({"id": "t1", "title": "task"}),
            agent: json!({"id": agent_id, "displayName": agent_id, "kind": "cli", "modelId": "stub-model"}),
            pinned: super::super::lineup::Pinned::for_test(json!({"agentId": agent_id, "targetKind": "cli", "modelId": "stub-model"})),
            base: String::new(),
            level: Level::Medium,
        }
    }

    #[tokio::test]
    async fn end_of_stream_does_not_wait_when_aborted_timed_out_or_shutting_down() {
        let state = test_state("usage-eos-fast");
        for (idx, (aborted, timed_out, shutdown)) in
            [(true, false, false), (false, true, false), (false, false, true)].into_iter().enumerate()
        {
            let tid = format!("usage-eos-t-{idx}");
            let worker = Worker { thread_id: tid.clone(), session_id: "s".into(), agent_id: "grok".into(), run_id: "r".into() };
            super::super::live::on_worker_chunk(&state, &worker, "{\"type\":\"text\",\"data\":\"hi\"}\n");
            assert!(!super::super::live::exit_seen(&tid));
            if shutdown {
                state.orchestrator.shut_down();
            }
            let job = dummy_job(&tid, "grok");
            let exit = Exit { code: Some(1), timed_out, started: true };
            let start = Instant::now();
            end_of_stream(&state, &job, &exit, aborted).await;
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "case {idx} waited {:?} (aborted={aborted}, timed_out={timed_out}, shutdown={shutdown})",
                start.elapsed()
            );
            super::super::live::released(&state, &worker);
        }
    }

    #[tokio::test]
    async fn api_failed_restores_empty_source_when_there_was_no_prior_usage() {
        let state = test_state("usage-api-failed-source");
        let tid = "usage-api-failed-empty-source";
        let job = dummy_job(tid, "api_empty_src");
        let thread = json!({"id": tid, "sessionId": "s1"});
        worker_prompt(&state, &job, &thread, "hello world prompt text").await;
        assert_eq!(thread_usage(tid).unwrap().source, "estimated");
        assert!(thread_usage(tid).unwrap().used > 0);
        api_failed(&state, &job, &thread).await;
        let after = thread_usage(tid).unwrap();
        assert_eq!((after.prompt, after.completion, after.used, after.source), (0, 0, 0, ""));
        assert_eq!(state.quotas.quota("api_empty_src").unwrap()["usedTokens"], 0);
        attempts().remove(tid);
    }
}
