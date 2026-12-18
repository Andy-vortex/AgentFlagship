//! Live parsing of worker output (the stream parsers of `executeCliWorker`, ops-workers.ts): the
//! answer deltas of a running worker go to the run's feedback message (`pushRunStreamDelta`), the
//! token figures to the usage meter, and the answer text to the receipt.
//!
//! The functions are called from fixed points of `worker_tap.rs` and `worker.rs`; the parsers
//! come later (stage 1 gaps, block G3). For now nothing is parsed, and the answer text is only
//! what an API worker set (`set_assistant_text`).

#![allow(unused_variables)]

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use super::worker_tap::Worker;
use crate::pty::PtyExit;
use crate::server::Shared;

/// Answer text of each thread's current attempt (`runtime.assistantOutput`).
static ANSWERS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

fn answers() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
    ANSWERS.lock().unwrap_or_else(|p| p.into_inner())
}

/// One piece of a worker's terminal output. `Some(text)` replaces the text broadcast as
/// `PTY_DATA`; the thread's log keeps the raw output. Runs on the terminal's reader thread:
/// async work (the feedback message) goes through `worker_tap::spawn`.
pub fn on_worker_chunk(state: &Shared, worker: &Worker, data: &str) -> Option<String> {
    None
}

/// The worker's process exited. Runs inside the async runtime, and may come after `worker.rs`
/// has seen the exit and asked for `assistant_text`: the end of the stream (`finalizeCliOutputs`)
/// cannot wait for this event.
pub fn on_worker_exit(state: &Shared, worker: &Worker, exit: &PtyExit) {}

/// The thread's output is no longer tapped (`worker_tap::unregister`).
pub fn released(state: &Shared, worker: &Worker) {}

/// Sets the answer text of a thread's attempt (an API worker's answer).
#[allow(dead_code)]
pub fn set_assistant_text(thread_id: &str, text: &str) {
    answers().insert(thread_id.to_string(), text.to_string());
}

/// Takes the answer text of a thread's attempt for its receipt; empty when there is none.
pub fn assistant_text(thread_id: &str) -> String {
    answers().remove(thread_id).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_text_is_taken_once() {
        assert_eq!(assistant_text("live-none"), "");
        set_assistant_text("live-one", "answer");
        assert_eq!(assistant_text("live-one"), "answer");
        assert_eq!(assistant_text("live-one"), "");
    }
}
