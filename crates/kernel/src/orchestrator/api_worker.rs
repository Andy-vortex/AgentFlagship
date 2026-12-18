//! Workers that are API models (`executeApiWorker` of ops-workers.ts).
//!
//! `execute` is called first thing in `worker.rs`'s `execute`; the API path comes later (stage 1
//! gaps, block G7). For now it declines every agent, so all of them take the CLI path.

#![allow(unused_variables)]

use std::sync::Arc;

use serde_json::Value;

use super::receipt::Exit;
use super::worker::{Job, PromptInput, Runtime};
use crate::server::Shared;

/// Runs the attempt when the agent is an API model; `None` leaves it to the CLI path.
pub async fn execute(
    state: &Shared,
    rt: &Arc<Runtime>,
    job: &Job,
    thread: &Value,
    dir: &str,
    timeout_s: i64,
    input: &PromptInput,
) -> Option<Exit> {
    None
}
