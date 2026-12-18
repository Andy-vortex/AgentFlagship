//! The output tap of worker terminals. Every terminal event passes through here on its way to the
//! sockets (`server::pty_events`): output of a registered worker thread is handed to the usage
//! meter (`usage::on_worker_chunk`) and to the live parser (`live::on_worker_chunk`), which may
//! replace the text that is broadcast; every other event, and any event kind added later, goes on
//! unchanged.
//!
//! Terminal events arrive on the terminal's reader thread, outside the async runtime: the hooks
//! are synchronous and must return quickly.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use crate::pty::{PtyEvent, PtyEvents};
use crate::server::{AppState, Shared};

/// A worker thread whose terminal output is tapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub thread_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub run_id: String,
}

static WORKERS: LazyLock<Mutex<HashMap<String, Worker>>> = LazyLock::new(Mutex::default);
static STATE: OnceLock<Weak<AppState>> = OnceLock::new();
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

fn workers() -> std::sync::MutexGuard<'static, HashMap<String, Worker>> {
    WORKERS.lock().unwrap_or_else(|p| p.into_inner())
}

fn bound() -> Option<Shared> {
    STATE.get().and_then(Weak::upgrade)
}

/// Records the kernel state the hooks receive, and the async runtime it runs on. The terminal
/// manager is part of that state, so only a weak reference is kept.
pub fn bind(state: &Shared) {
    let _ = STATE.set(Arc::downgrade(state));
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let _ = RUNTIME.set(runtime);
    }
}

/// Starts async work from a hook. The output hooks run on a terminal's reader thread, where
/// `tokio::spawn` panics (and a panic stops the kernel); this goes through the bound runtime. Without
/// one (unit tests) the work is dropped.
#[allow(dead_code)]
pub fn spawn<F>(work: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Some(runtime) = RUNTIME.get() {
        runtime.spawn(work);
    }
}

/// Taps the terminal output of `worker.thread_id` until `unregister`.
pub fn register(worker: Worker) {
    workers().insert(worker.thread_id.clone(), worker);
}

/// Stops tapping a thread's output.
pub fn unregister(thread_id: &str) {
    let removed = workers().remove(thread_id);
    if let (Some(worker), Some(state)) = (removed, bound()) {
        super::usage::released(&state, &worker);
        super::live::released(&state, &worker);
    }
}

fn registered(thread_id: &str) -> Option<Worker> {
    workers().get(thread_id).cloned()
}

/// What the tap does with an event of a registered worker: `Some(text)` replaces the output text
/// that is passed on.
type Hook = dyn Fn(&Worker, &PtyEvent) -> Option<String> + Send + Sync;

fn tap(inner: PtyEvents, hook: Arc<Hook>) -> PtyEvents {
    Arc::new(move |event| {
        // No exhaustive match: an event kind added later is passed on untouched.
        let mut worker = None;
        if let PtyEvent::Data { id, .. } = &event {
            worker = registered(id);
        }
        if let PtyEvent::Exit { id, .. } = &event {
            worker = registered(id);
        }
        let Some(worker) = worker else { return inner(event) };
        let replaced = hook(&worker, &event);
        match (event, replaced) {
            (PtyEvent::Data { id, session_id, .. }, Some(data)) => inner(PtyEvent::Data { id, session_id, data }),
            (event, _) => inner(event),
        }
    })
}

/// Wraps the socket sink of terminal events (`main.rs`).
pub fn wrap(inner: PtyEvents) -> PtyEvents {
    tap(
        inner,
        Arc::new(|worker, event| {
            let state = bound()?;
            if let PtyEvent::Data { data, .. } = event {
                super::usage::on_worker_chunk(&state, worker, data);
                return super::live::on_worker_chunk(&state, worker, data);
            }
            if let PtyEvent::Exit { exit, .. } = event {
                super::live::on_worker_exit(&state, worker, exit);
            }
            None
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::PtyExit;

    type Seen = Arc<Mutex<Vec<String>>>;

    /// A sink that writes down what reached it.
    fn sink() -> (PtyEvents, Seen) {
        let seen: Seen = Arc::default();
        let log = seen.clone();
        let events: PtyEvents = Arc::new(move |event| {
            let mut line = "other".to_string();
            if let PtyEvent::Data { id, session_id, data } = &event {
                line = format!("data {id} {session_id} {data}");
            }
            if let PtyEvent::Exit { id, session_id, exit } = &event {
                line = format!("exit {id} {session_id} {:?}", exit.code);
            }
            log.lock().unwrap().push(line);
        });
        (events, seen)
    }

    fn worker(thread: &str) -> Worker {
        Worker { thread_id: thread.into(), session_id: "s1".into(), agent_id: "codex".into(), run_id: "r1".into() }
    }

    fn data(id: &str, text: &str) -> PtyEvent {
        PtyEvent::Data { id: id.into(), session_id: "s1".into(), data: text.into() }
    }

    fn exit(id: &str) -> PtyEvent {
        PtyEvent::Exit { id: id.into(), session_id: "s1".into(), exit: Arc::new(PtyExit { code: Some(3), ..Default::default() }) }
    }

    #[test]
    fn events_pass_through_unchanged() {
        let (inner, seen) = sink();
        let events = wrap(inner);
        register(worker("tap-pass-registered"));
        events(data("tap-pass-other", "a\r\nb"));
        events(data("tap-pass-registered", "\x1b[31mred\x1b[0m"));
        events(exit("tap-pass-other"));
        events(exit("tap-pass-registered"));
        unregister("tap-pass-registered");
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "data tap-pass-other s1 a\r\nb",
                "data tap-pass-registered s1 \x1b[31mred\x1b[0m",
                "exit tap-pass-other s1 Some(3)",
                "exit tap-pass-registered s1 Some(3)"
            ]
        );
    }

    #[test]
    fn only_registered_threads_reach_the_hooks() {
        let (inner, seen) = sink();
        let calls: Seen = Arc::default();
        let log = calls.clone();
        let events = tap(
            inner,
            Arc::new(move |w, e| {
                let kind = if matches!(e, PtyEvent::Data { .. }) { "data" } else { "exit" };
                log.lock().unwrap().push(format!("{kind} {} {} {}", w.thread_id, w.agent_id, w.run_id));
                None
            }),
        );
        events(data("tap-reg-a", "before"));
        register(worker("tap-reg-a"));
        assert_eq!(registered("tap-reg-a"), Some(worker("tap-reg-a")));
        events(data("tap-reg-a", "during"));
        events(exit("tap-reg-a"));
        events(data("tap-reg-b", "elsewhere"));
        unregister("tap-reg-a");
        assert_eq!(registered("tap-reg-a"), None);
        events(data("tap-reg-a", "after"));
        assert_eq!(*calls.lock().unwrap(), ["data tap-reg-a codex r1", "exit tap-reg-a codex r1"]);
        assert_eq!(seen.lock().unwrap().len(), 5, "every event is passed on");
        unregister("tap-reg-a");
    }

    #[test]
    fn work_from_a_reader_thread_without_a_bound_runtime_is_dropped_not_a_panic() {
        std::thread::spawn(|| spawn(async {})).join().expect("no panic outside the runtime");
    }

    #[test]
    fn a_hook_may_replace_the_output_text_only() {
        let (inner, seen) = sink();
        let events = tap(inner, Arc::new(|_, e| matches!(e, PtyEvent::Data { .. }).then(|| "parsed".to_string())));
        register(worker("tap-replace"));
        events(data("tap-replace", "{\"type\":\"text\"}"));
        events(exit("tap-replace"));
        unregister("tap-replace");
        events(data("tap-replace", "raw"));
        assert_eq!(*seen.lock().unwrap(), ["data tap-replace s1 parsed", "exit tap-replace s1 Some(3)", "data tap-replace s1 raw"]);
    }
}
