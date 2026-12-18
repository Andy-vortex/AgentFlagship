//! The usage meter of worker threads (model-quota-tracker.ts calls in ops-workers.ts,
//! `recordWorkerDispatchTranscript` and `recordTelemetryMetric` of ops-context.ts): prompt and
//! stream tokens of each attempt, the call entry of the run's evidence, the telemetry row of each
//! attempt and the dispatch transcript.
//!
//! The functions are called from fixed points of `worker.rs`, `worker_tap.rs` and `main.rs`;
//! their bodies are filled in later (stage 1 gaps, block G4). For now they do nothing.

#![allow(unused_variables)]

use serde_json::Value;

use super::receipt::Exit;
use super::worker::{Job, PromptInput};
use super::worker_tap::Worker;
use crate::server::Shared;

/// Token figures a structured CLI reported (`parsed.tokens` of the stream parsers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParsedTokens {
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub total: Option<i64>,
}

/// Raw terminal output of a worker (`ingestPtyChunk` and the estimate of unparsed CLIs). Runs on
/// the terminal's reader thread: async work goes through `worker_tap::spawn`.
pub fn on_worker_chunk(state: &Shared, worker: &Worker, data: &str) {}

/// What the live parser (`live.rs`) made of a structured CLI's output: the terminal text it
/// produced and the token figures it read (`recordStreamDeltaTokens`, `parsed.tokens`).
/// `aggregate` marks the totals read when the stream ends (`getAggregatedTokens`).
#[allow(dead_code)]
pub fn parsed_output(state: &Shared, worker: &Worker, terminal: &str, tokens: Option<ParsedTokens>, aggregate: bool) {}

/// The thread's output is no longer tapped (`worker_tap::unregister`).
pub fn released(state: &Shared, worker: &Worker) {}

/// The prompt of one attempt was built (`recordPromptTokens`). `model` is the model the route
/// asks for, if any.
pub async fn worker_prompt(state: &Shared, job: &Job, thread: &Value, prompt: &str, model: Option<&str>) {}

/// The dispatch transcript of one attempt (`recordWorkerDispatchTranscript`). `system_prompt` is
/// set for API workers only.
pub async fn dispatched(
    state: &Shared,
    job: &Job,
    thread: &Value,
    prompt: &str,
    model: Option<&str>,
    system_prompt: Option<&str>,
    input: &PromptInput,
) {
}

/// The call entry of an attempt, before it joins the run's evidence (`meter` of
/// ops-lifecycle.ts).
pub fn call_started(call: &mut Value, state: &Shared, job: &Job, thread: &Value) {}

/// The call entry once the attempt's process exited: input, output, source and rate. Runs while
/// the run is locked.
pub fn call_finished(call: &mut Value, state: &Shared, job: &Job, exit: &Exit, aborted: bool) {}

/// One attempt ended: the telemetry row of phase `worker` or `rework`.
pub async fn attempt_finished(state: &Shared, job: &Job, thread: &Value, attempt_no: i64, exit: &Exit, aborted: bool) {}

/// The kernel stops: usage not yet written is written now (`flushPersistence`).
pub async fn flush_on_exit(state: &Shared) {}
