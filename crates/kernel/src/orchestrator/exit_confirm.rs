//! Exit confirmation of worker process trees (design `stage1-process-containment.md` 3.1–3.5, 4.2).
//!
//! Two layers live here:
//! 1. The process-wide overlay & active confirmation registry (`STATE`), which tracks every
//!    worker currently confirming its exit, lays `exitConfirmation` (and `usage::overlay_thread`)
//!    over `THREAD_UPDATED` and `session_detail`, guards against attempt-restart races with a
//!    monotonic generation counter, and executes shutdown step 4 ([`abandon_all`]).
//! 2. The injectable state machine & virtual-clock test suite (`mod tests`), which verifies every
//!    transition of design 3.1–3.3 (`Running → Stopping/Confirming → Confirmed | Unconfirmed →
//!    Abandoned | ShutdownAbandoned`) with an injectable `Clock` + `Probe` and zero real sleeps.
//!
//! Locking discipline: `STATE` is a synchronous `Mutex` held only for brief in-memory map updates.
//! It is never held across `.await` and never calls into `pty`, `containment`, `worktree_quarantine`,
//! `db` or `hub` while held, so no lock-order cycle with `pty` or `containment` can exist.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use contain::common::Containment;
use serde_json::{Map, Value, json};

use crate::logging;
use crate::server::Shared;
use crate::worktree_quarantine::{self, Kind, Target};

/// Retry interval while exit confirmation is unconfirmed (2 s, TS `EXIT_CONFIRM_RETRY_MS`).
pub const EXIT_CONFIRM_RETRY: Duration = contain::common::EXIT_CONFIRM_RETRY;
/// Maximum time spent in `Unconfirmed` before abandoning and quarantining (60 s, TS `EXIT_CONFIRM_TIMEOUT_MS`).
pub const EXIT_CONFIRM_LIMIT: Duration = contain::common::EXIT_CONFIRM_LIMIT;
/// Upper bound `abandon_all` waits for each terminal's last forced kill and member list.
const ABANDON_WAIT: Duration = Duration::from_secs(2);
/// Reason written to the quarantine list when shutdown abandons an unconfirmed worker.
const SHUTDOWN_REASON: &str = "关机时执行器退出仍未确认";

/// Information persisted into `receipt.quarantine` when exit confirmation is abandoned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonedInfo {
    pub path: String,
    pub reason: String,
    pub pids: Vec<u32>,
}

/// Formats `latestLine` / `exitConfirmation.reason` while unconfirmed (matches TS `ops-workers.ts`).
pub fn format_unconfirmed_line(reason: &str, pids: &[u32], retry_ms: u64, timeout_ms: u64) -> String {
    let pid_part = if pids.is_empty() {
        String::new()
    } else {
        let joined: Vec<String> = pids.iter().map(u32::to_string).collect();
        format!("（PID {}）", joined.join(", "))
    };
    format!("退出未确认：{reason}{pid_part}，每 {} 秒重试结束进程组，最长等待 {} 秒", retry_ms / 1000, timeout_ms / 1000)
}

/// Inputs to build a contract-compliant `ExitConfirmation` JSON object (design 4.2, `protocol.ts`).
pub struct OverlayFields<'a> {
    pub state: &'a str,
    pub reason: &'a str,
    pub pids: &'a [u32],
    pub outsiders: Option<&'a [u32]>,
    pub since_ms: i64,
    pub retry_ms: u64,
    pub timeout_ms: u64,
    pub containment: Option<Containment>,
    pub quarantined_path: Option<&'a str>,
}

/// Builds a contract-compliant `ExitConfirmation` JSON object (design 4.2, `protocol.ts`).
pub fn build_overlay(fields: OverlayFields<'_>) -> Value {
    let mut map = Map::new();
    map.insert("state".into(), json!(fields.state));
    map.insert("reason".into(), json!(fields.reason));
    map.insert("pids".into(), json!(fields.pids));
    if let Some(outsiders) = fields.outsiders.filter(|o| !o.is_empty()) {
        map.insert("outsiders".into(), json!(outsiders));
    }
    map.insert("since".into(), json!(fields.since_ms));
    map.insert("retryMs".into(), json!(fields.retry_ms));
    map.insert("timeoutMs".into(), json!(fields.timeout_ms));
    if let Some(containment) = fields.containment {
        map.insert("containment".into(), json!(containment));
    }
    if let Some(path) = fields.quarantined_path.filter(|p| !p.is_empty()) {
        map.insert("quarantinedPath".into(), json!(path));
    }
    Value::Object(map)
}

// ---------------------------------------------------------------------------------------------
// Process-wide registry & thread overlay

struct ActiveRecord {
    state_key: usize,
    generation: u64,
    target: Target,
    containment: Option<Containment>,
    since_ms: Option<i64>,
    last_reason: String,
    last_pids: Vec<u32>,
}

#[derive(Default)]
struct Store {
    active: HashMap<String, ActiveRecord>,
    overlays: HashMap<String, (u64, Value)>,
    shutdown_states: HashSet<usize>,
    next_gen: u64,
}

static STATE: LazyLock<Mutex<Store>> = LazyLock::new(Mutex::default);

fn lock_store() -> std::sync::MutexGuard<'static, Store> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

fn state_key(state: &Shared) -> usize {
    Arc::as_ptr(state) as usize
}

/// Registers a worker attempt as active for exit confirmation and clears any previous overlay for
/// this thread (e.g. from an earlier attempt). Returns a monotonic generation token that guards
/// all subsequent state updates for this attempt.
pub fn register(state: &Shared, thread_id: &str, target: Target) -> u64 {
    let key = state_key(state);
    let mut store = lock_store();
    store.next_gen = store.next_gen.wrapping_add(1).max(1);
    let generation = store.next_gen;
    store.overlays.remove(thread_id);
    store.active.insert(
        thread_id.to_string(),
        ActiveRecord {
            state_key: key,
            generation,
            target,
            containment: None,
            since_ms: None,
            last_reason: String::new(),
            last_pids: Vec::new(),
        },
    );
    generation
}

/// Records an `Unconfirmed` transition for `(thread_id, generation)` and updates the memory
/// overlay. Returns `Some(formatted_line)` if this attempt is still current and not
/// shutdown-abandoned; `None` if stale or shutting down.
pub fn mark_unconfirmed(
    state: &Shared,
    thread_id: &str,
    generation: u64,
    since_ms: i64,
    reason: &str,
    pids: &[u32],
    containment: Option<Containment>,
) -> Option<String> {
    let key = state_key(state);
    let retry_ms = EXIT_CONFIRM_RETRY.as_millis() as u64;
    let timeout_ms = EXIT_CONFIRM_LIMIT.as_millis() as u64;
    let line = format_unconfirmed_line(reason, pids, retry_ms, timeout_ms);
    let mut store = lock_store();
    if store.shutdown_states.contains(&key) {
        return None;
    }
    let record = store.active.get_mut(thread_id)?;
    if record.generation != generation {
        return None;
    }
    record.since_ms = Some(since_ms);
    record.last_reason = reason.to_string();
    record.last_pids = pids.to_vec();
    if containment.is_some() {
        record.containment = containment;
    }
    let overlay = build_overlay(OverlayFields {
        state: "unconfirmed",
        reason: &line,
        pids,
        outsiders: None,
        since_ms,
        retry_ms,
        timeout_ms,
        containment: record.containment,
        quarantined_path: None,
    });
    store.overlays.insert(thread_id.to_string(), (generation, overlay));
    Some(line)
}

/// Marks `(thread_id, generation)` as confirmed: removes its active record and clears its
/// `exitConfirmation` overlay so subsequent `THREAD_UPDATED` and `session_detail` omit the field.
pub fn mark_confirmed(thread_id: &str, generation: u64) {
    let mut store = lock_store();
    if store.active.get(thread_id).is_some_and(|r| r.generation == generation) {
        store.active.remove(thread_id);
    }
    if store.overlays.get(thread_id).is_some_and(|(g, _)| *g == generation) {
        store.overlays.remove(thread_id);
    }
}

/// Details of an `Abandoned` transition (60 s limit reached, not shutdown).
pub struct AbandonTransition<'a> {
    pub generation: u64,
    pub since_ms: i64,
    pub reason: &'a str,
    pub pids: &'a [u32],
    pub containment: Option<Containment>,
    pub quarantined_path: Option<&'a str>,
}

/// Marks `(thread_id, generation)` as abandoned (60 s limit reached, not shutdown): removes its
/// active record and publishes the `abandoned` overlay (with `quarantinedPath`). Returns `true`
/// if this call won the transition, or `false` if shutdown (`abandon_all`) or a newer attempt
/// already claimed the record.
pub fn mark_abandoned(state: &Shared, thread_id: &str, transition: AbandonTransition<'_>) -> bool {
    let key = state_key(state);
    let retry_ms = EXIT_CONFIRM_RETRY.as_millis() as u64;
    let timeout_ms = EXIT_CONFIRM_LIMIT.as_millis() as u64;
    let mut store = lock_store();
    if store.shutdown_states.contains(&key) {
        return false;
    }
    let Some(record) = store.active.get(thread_id) else {
        return false;
    };
    if record.generation != transition.generation {
        return false;
    }
    let effective_since = record.since_ms.unwrap_or(transition.since_ms);
    let effective_containment = transition.containment.or(record.containment);
    store.active.remove(thread_id);
    let overlay = build_overlay(OverlayFields {
        state: "abandoned",
        reason: transition.reason,
        pids: transition.pids,
        outsiders: None,
        since_ms: effective_since,
        retry_ms,
        timeout_ms,
        containment: effective_containment,
        quarantined_path: transition.quarantined_path,
    });
    store.overlays.insert(thread_id.to_string(), (transition.generation, overlay));
    true
}

/// Removes an active record without touching overlays (used when an attempt exits on shutdown or
/// fails before entering confirmation).
pub fn unregister(thread_id: &str, generation: u64) {
    let mut store = lock_store();
    if store.active.get(thread_id).is_some_and(|r| r.generation == generation) {
        store.active.remove(thread_id);
    }
}

/// Whether `abandon_all` has already run for this `AppState`.
pub fn is_shutdown_abandoned(state: &Shared) -> bool {
    lock_store().shutdown_states.contains(&state_key(state))
}

/// Lays both per-thread usage (`usage::overlay_thread`) and `exitConfirmation` over a `ThreadNode`.
/// Called from `managed::emit_thread` (`THREAD_UPDATED`), `control::intervene`, and
/// [`overlay_session`] (`routes.rs` & `server.rs` `session_detail` call sites).
pub fn overlay_thread(thread: &mut Value) {
    super::usage::overlay_thread(thread);
    let Some(id) = thread["id"].as_str() else { return };
    let overlay = lock_store().overlays.get(id).map(|(_, v)| v.clone());
    if let (Some(overlay), Some(map)) = (overlay, thread.as_object_mut()) {
        map.insert("exitConfirmation".into(), overlay);
    }
}

/// Applies [`overlay_thread`] to every thread inside a `SessionDetail` JSON object.
pub fn overlay_session(detail: &mut Value) {
    if let Some(threads) = detail.get_mut("threads").and_then(Value::as_array_mut) {
        for thread in threads {
            overlay_thread(thread);
        }
    }
}

/// Shutdown step 4 (design 3.5): runs after `pty.stop_all` and `control::settle`, before
/// `db.close()`. Only workers that are STILL confirming or unconfirmed after settle are touched:
/// each gets a last forced kill and member listing via `pty.abandon`, survivors are written to
/// the quarantine list (`Kind::Shutdown`), and every record is marked finished so late exits,
/// checks and timers no longer write to `thread_nodes` or clean up worktrees.
///
/// Note (ruling 3): `ShutdownAbandoned` never blocks a worker from recording `exitedAt` on its
/// run attempt before the database closes.
pub async fn abandon_all(state: &Shared) {
    let key = state_key(state);
    let remaining: Vec<(String, ActiveRecord)> = {
        let mut store = lock_store();
        store.shutdown_states.insert(key);
        let ids: Vec<String> = store.active.iter().filter(|(_, r)| r.state_key == key).map(|(id, _)| id.clone()).collect();
        let mut drained = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(rec) = store.active.remove(&id) {
                drained.push((id, rec));
            }
        }
        drained
    };
    if remaining.is_empty() {
        return;
    }
    for (tid, _) in &remaining {
        state.pty.abandon(tid);
    }
    let results = futures_util::future::join_all(remaining.into_iter().map(|(tid, rec)| {
        let state = state.clone();
        async move {
            let final_exit = tokio::time::timeout(ABANDON_WAIT, state.pty.wait(&tid)).await.ok().flatten();
            let (confirmed, pids) = match final_exit {
                Some(exit) if !exit.abandoned => (true, Vec::new()),
                Some(exit) => {
                    let pids = if !exit.survivors.is_empty() { exit.survivors.clone() } else { rec.last_pids.clone() };
                    (false, pids)
                }
                None => (false, rec.last_pids.clone()),
            };
            if !confirmed {
                let reason = if rec.last_reason.is_empty() { SHUTDOWN_REASON.to_string() } else { rec.last_reason.clone() };
                logging::warn(
                    "DISPATCH",
                    "关机收尾放弃未确认的执行器，工作树已写入隔离清单",
                    json!({ "threadId": tid, "path": rec.target.path.to_string_lossy(), "pids": pids, "reason": reason }),
                );
                let _ = worktree_quarantine::quarantine(&state, &rec.target, Kind::Shutdown, &reason, &pids).await;
            }
        }
    }))
    .await;
    let _ = results;
}

/// Drops test-only records for a given `AppState` (keeps tests isolated without leaking `STATE`).
#[cfg(test)]
pub(crate) fn clear_for_test(state: &Shared) {
    let key = state_key(state);
    let mut store = lock_store();
    let ids: Vec<String> = store.active.iter().filter(|(_, r)| r.state_key == key).map(|(id, _)| id.clone()).collect();
    for id in ids {
        store.active.remove(&id);
        store.overlays.remove(&id);
    }
    store.shutdown_states.remove(&key);
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::{oneshot, watch};

    use super::*;
    use crate::pty::{CONFIRM_QUICK, EXIT_UNCONFIRMED, STOP_UNCONFIRMED};
    use crate::server::AppState;
    use crate::util;

    const QUICK_POLL: Duration = Duration::from_millis(100);

    // -----------------------------------------------------------------------------------------
    // Injectable virtual clock & state machine (design 3.1–3.3, 7.3 — zero real sleeps)

    trait Clock: Send + Sync {
        fn now(&self) -> Duration;
        fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    }

    #[derive(Default)]
    struct FakeClockInner {
        now: Duration,
        sleepers: Vec<(Duration, oneshot::Sender<()>)>,
    }

    #[derive(Default)]
    struct FakeClock {
        inner: Mutex<FakeClockInner>,
    }

    impl FakeClock {
        fn advance(&self, delta: Duration) {
            let mut inner = self.inner.lock().unwrap();
            inner.now += delta;
            let now = inner.now;
            let mut due = Vec::new();
            let mut i = 0;
            while i < inner.sleepers.len() {
                if inner.sleepers[i].0 <= now {
                    due.push(inner.sleepers.swap_remove(i).1);
                } else {
                    i += 1;
                }
            }
            drop(inner);
            for tx in due {
                let _ = tx.send(());
            }
        }

        /// Advances directly to the next pending timer, returning `true` if one was woken.
        fn advance_to_next(&self) -> bool {
            let mut inner = self.inner.lock().unwrap();
            let Some(next) = inner.sleepers.iter().map(|(d, _)| *d).min() else {
                return false;
            };
            if next > inner.now {
                inner.now = next;
            }
            let now = inner.now;
            let mut due = Vec::new();
            let mut i = 0;
            while i < inner.sleepers.len() {
                if inner.sleepers[i].0 <= now {
                    due.push(inner.sleepers.swap_remove(i).1);
                } else {
                    i += 1;
                }
            }
            drop(inner);
            for tx in due {
                let _ = tx.send(());
            }
            true
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.inner.lock().unwrap().now
        }

        fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            if duration.is_zero() {
                return Box::pin(async {});
            }
            let (tx, rx) = oneshot::channel();
            {
                let mut inner = self.inner.lock().unwrap();
                let deadline = inner.now + duration;
                inner.sleepers.push((deadline, tx));
            }
            Box::pin(async move {
                let _ = rx.await;
            })
        }
    }

    trait Probe: Send + Sync {
        fn kill_tree(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
        fn list_members(&self) -> Pin<Box<dyn Future<Output = Option<Vec<u32>>> + Send + '_>>;
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum State {
        Stopping,
        Confirming,
        Unconfirmed { since_ms: i64, reason: String, pids: Vec<u32> },
        Confirmed,
        Abandoned { reason: String, pids: Vec<u32> },
        ShutdownAbandoned { pids: Vec<u32> },
    }

    #[derive(Debug, Clone, Copy)]
    struct Config {
        quick: Duration,
        retry: Duration,
        limit: Duration,
        grace: Duration,
    }

    impl Default for Config {
        fn default() -> Self {
            Self { quick: CONFIRM_QUICK, retry: EXIT_CONFIRM_RETRY, limit: EXIT_CONFIRM_LIMIT, grace: contain::common::KILL_GRACE }
        }
    }

    struct Machine {
        config: Config,
    }

    impl Machine {
        fn new(config: Config) -> Self {
            Self { config }
        }

        async fn confirm_after_leader_exit<C, P, F>(
            &self,
            clock: &C,
            probe: &P,
            shutdown: &mut watch::Receiver<bool>,
            mut recheck: Option<&mut watch::Receiver<u64>>,
            mut on_state: F,
        ) -> State
        where
            C: Clock,
            P: Probe,
            F: FnMut(&State),
        {
            if *shutdown.borrow() {
                return self.shutdown_abandon(probe, &mut on_state).await;
            }
            on_state(&State::Confirming);
            probe.kill_tree().await;

            let quick_deadline = clock.now() + self.config.quick;
            let mut last_pids: Vec<u32>;
            loop {
                if *shutdown.borrow() {
                    return self.shutdown_abandon(probe, &mut on_state).await;
                }
                match probe.list_members().await {
                    Some(pids) if pids.is_empty() => {
                        on_state(&State::Confirmed);
                        return State::Confirmed;
                    }
                    Some(pids) => last_pids = pids,
                    None => last_pids = Vec::new(),
                }
                let now = clock.now();
                if now >= quick_deadline {
                    break;
                }
                let step = (quick_deadline - now).min(QUICK_POLL);
                let woke_shutdown = tokio::select! {
                    _ = clock.sleep(step) => false,
                    _ = shutdown.wait_for(|s| *s) => true,
                };
                if woke_shutdown {
                    return self.shutdown_abandon(probe, &mut on_state).await;
                }
            }

            let unconfirmed_start = clock.now();
            let since_ms = util::now_ms();
            let deadline = unconfirmed_start + self.config.limit;
            let state = State::Unconfirmed { since_ms, reason: EXIT_UNCONFIRMED.into(), pids: last_pids.clone() };
            on_state(&state);

            let mut seen_recheck = recheck.as_ref().map(|r| *r.borrow()).unwrap_or(0);
            loop {
                let now = clock.now();
                if *shutdown.borrow() {
                    return self.shutdown_abandon(probe, &mut on_state).await;
                }
                if now >= deadline {
                    let abandoned = State::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: last_pids };
                    on_state(&abandoned);
                    return abandoned;
                }
                let wait = (deadline - now).min(self.config.retry);
                let pending_recheck = recheck.as_ref().is_some_and(|r| *r.borrow() != seen_recheck);
                if !pending_recheck {
                    let woke_shutdown = tokio::select! {
                        _ = clock.sleep(wait) => false,
                        _ = shutdown.wait_for(|s| *s) => true,
                        _ = wait_recheck(recheck.as_deref_mut(), seen_recheck) => false,
                    };
                    if woke_shutdown {
                        return self.shutdown_abandon(probe, &mut on_state).await;
                    }
                }
                if let Some(rx) = recheck.as_deref() {
                    seen_recheck = *rx.borrow();
                }
                if *shutdown.borrow() {
                    return self.shutdown_abandon(probe, &mut on_state).await;
                }
                probe.kill_tree().await;
                match probe.list_members().await {
                    Some(pids) if pids.is_empty() => {
                        on_state(&State::Confirmed);
                        return State::Confirmed;
                    }
                    Some(pids) => last_pids = pids,
                    None => last_pids = Vec::new(),
                }
                if clock.now() >= deadline {
                    let abandoned = State::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: last_pids };
                    on_state(&abandoned);
                    return abandoned;
                }
                let next = State::Unconfirmed { since_ms, reason: EXIT_UNCONFIRMED.into(), pids: last_pids.clone() };
                on_state(&next);
            }
        }

        async fn confirm_on_stop<C, P, F>(
            &self,
            clock: &C,
            probe: &P,
            mut leader_exit: oneshot::Receiver<()>,
            shutdown: &mut watch::Receiver<bool>,
            mut on_state: F,
        ) -> State
        where
            C: Clock,
            P: Probe,
            F: FnMut(&State),
        {
            enum Step {
                Leader,
                Timer,
                Shutdown,
            }
            if *shutdown.borrow() {
                return self.shutdown_abandon(probe, &mut on_state).await;
            }
            on_state(&State::Stopping);
            let step = tokio::select! {
                _ = &mut leader_exit => Step::Leader,
                _ = clock.sleep(self.config.grace) => Step::Timer,
                _ = shutdown.wait_for(|s| *s) => Step::Shutdown,
            };
            match step {
                Step::Leader => return self.confirm_after_leader_exit(clock, probe, shutdown, None, on_state).await,
                Step::Shutdown => return self.shutdown_abandon(probe, &mut on_state).await,
                Step::Timer => {}
            }

            let deadline = clock.now() + self.config.limit;
            let mut since_ms = None;
            loop {
                probe.kill_tree().await;
                let now = clock.now();
                let wait = deadline.saturating_sub(now).min(self.config.retry);
                let step = tokio::select! {
                    _ = &mut leader_exit => Step::Leader,
                    _ = clock.sleep(wait) => Step::Timer,
                    _ = shutdown.wait_for(|s| *s) => Step::Shutdown,
                };
                match step {
                    Step::Leader => return self.confirm_after_leader_exit(clock, probe, shutdown, None, on_state).await,
                    Step::Shutdown => return self.shutdown_abandon(probe, &mut on_state).await,
                    Step::Timer => {}
                }
                if leader_exit.try_recv().is_ok() {
                    return self.confirm_after_leader_exit(clock, probe, shutdown, None, on_state).await;
                }
                if *shutdown.borrow() {
                    return self.shutdown_abandon(probe, &mut on_state).await;
                }
                let pids = probe.list_members().await.unwrap_or_default();
                if clock.now() >= deadline {
                    probe.kill_tree().await;
                    match probe.list_members().await {
                        Some(empty) if empty.is_empty() => {
                            on_state(&State::Confirmed);
                            return State::Confirmed;
                        }
                        Some(left) => {
                            let abandoned = State::Abandoned { reason: STOP_UNCONFIRMED.into(), pids: left };
                            on_state(&abandoned);
                            return abandoned;
                        }
                        None => {
                            let abandoned = State::Abandoned { reason: STOP_UNCONFIRMED.into(), pids };
                            on_state(&abandoned);
                            return abandoned;
                        }
                    }
                }
                let since = *since_ms.get_or_insert_with(util::now_ms);
                on_state(&State::Unconfirmed { since_ms: since, reason: STOP_UNCONFIRMED.into(), pids });
            }
        }

        async fn shutdown_abandon<P, F>(&self, probe: &P, on_state: &mut F) -> State
        where
            P: Probe,
            F: FnMut(&State),
        {
            probe.kill_tree().await;
            let pids = probe.list_members().await.unwrap_or_default();
            let state = State::ShutdownAbandoned { pids };
            on_state(&state);
            state
        }
    }

    async fn wait_recheck(rx: Option<&mut watch::Receiver<u64>>, seen: u64) {
        match rx {
            Some(rx) => {
                let _ = rx.wait_for(|v| *v != seen).await;
            }
            None => std::future::pending::<()>().await,
        }
    }

    struct FakeProbe {
        kills: AtomicUsize,
        checks: AtomicUsize,
        replies: Mutex<VecDeque<Option<Vec<u32>>>>,
        default_reply: Option<Vec<u32>>,
        clock: Arc<FakeClock>,
        check_delay: Duration,
    }

    impl FakeProbe {
        fn new(clock: Arc<FakeClock>, replies: Vec<Option<Vec<u32>>>, default_reply: Option<Vec<u32>>) -> Self {
            Self {
                kills: AtomicUsize::new(0),
                checks: AtomicUsize::new(0),
                replies: Mutex::new(replies.into()),
                default_reply,
                clock,
                check_delay: Duration::ZERO,
            }
        }

        fn with_delay(mut self, delay: Duration) -> Self {
            self.check_delay = delay;
            self
        }

        fn kills(&self) -> usize {
            self.kills.load(Ordering::SeqCst)
        }

        fn checks(&self) -> usize {
            self.checks.load(Ordering::SeqCst)
        }
    }

    impl Probe for FakeProbe {
        fn kill_tree(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                self.kills.fetch_add(1, Ordering::SeqCst);
            })
        }

        fn list_members(&self) -> Pin<Box<dyn Future<Output = Option<Vec<u32>>> + Send + '_>> {
            Box::pin(async move {
                if !self.check_delay.is_zero() {
                    self.clock.sleep(self.check_delay).await;
                }
                self.checks.fetch_add(1, Ordering::SeqCst);
                let next = self.replies.lock().unwrap().pop_front();
                next.unwrap_or_else(|| self.default_reply.clone())
            })
        }
    }

    async fn drive_to_completion<T>(clock: &FakeClock, handle: tokio::task::JoinHandle<T>) -> T {
        loop {
            for _ in 0..8 {
                if handle.is_finished() {
                    return handle.await.unwrap();
                }
                tokio::task::yield_now().await;
            }
            if !clock.advance_to_next() {
                if handle.is_finished() {
                    return handle.await.unwrap();
                }
                tokio::task::yield_now().await;
            }
        }
    }

    #[tokio::test]
    async fn retries_every_2s_and_confirms_once_members_disappear() {
        let clock = Arc::new(FakeClock::default());
        // Stay alive through the 1 s quick window (~11 polls) plus 2 retries, then empty.
        let mut replies: Vec<Option<Vec<u32>>> = vec![Some(vec![4242]); 13];
        replies.push(Some(vec![]));
        let probe = Arc::new(FakeProbe::new(clock.clone(), replies, Some(vec![])));
        let (_tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            let result = Machine::new(Config::default())
                .confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, None, |s| seen.push(s.clone()))
                .await;
            (result, seen)
        });

        let (result, seen) = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::Confirmed);
        assert!(matches!(seen.first(), Some(State::Confirming)));
        assert!(seen.iter().any(|s| matches!(s, State::Unconfirmed { pids, .. } if pids == &[4242])));
        assert_eq!(seen.last(), Some(&State::Confirmed));
        assert!(clock.now() >= Duration::from_secs(5));
        assert!(clock.now() < EXIT_CONFIRM_LIMIT);
        assert!(probe.kills() >= 3);
    }

    #[tokio::test]
    async fn expires_after_60s_and_transitions_to_abandoned() {
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![], Some(vec![9001, 9002])));
        let (_tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            Machine::new(Config::default()).confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, None, |_| {}).await
        });

        let result = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: vec![9001, 9002] });
        assert!(clock.now() >= CONFIRM_QUICK + EXIT_CONFIRM_LIMIT);
        assert!(probe.kills() >= 30);
    }

    #[tokio::test]
    async fn probe_failure_counts_as_unconfirmed_not_confirmed() {
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![], None));
        let (_tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            Machine::new(Config::default()).confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, None, |_| {}).await
        });

        let result = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::Abandoned { reason: EXIT_UNCONFIRMED.into(), pids: vec![] });
    }

    #[tokio::test]
    async fn shutdown_abandons_immediately_with_one_last_kill_and_list() {
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![], Some(vec![7777])));
        let (tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            Machine::new(Config::default()).confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, None, |_| {}).await
        });

        // Advance into Unconfirmed (~5 s), then fire shutdown.
        while clock.now() < Duration::from_secs(5) {
            tokio::task::yield_now().await;
            clock.advance_to_next();
        }
        let _ = tx.send(true);
        let result = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::ShutdownAbandoned { pids: vec![7777] });
        assert!(clock.now() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn stop_and_simultaneous_leader_exit_proceeds_to_confirmed() {
        // Race 1: leader exits at the exact same instant stop is requested.
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![Some(vec![])], Some(vec![])));
        let (leader_tx, leader_rx) = oneshot::channel();
        let _ = leader_tx.send(());
        let (_tx, mut shutdown) = watch::channel(false);
        let mut seen = Vec::new();

        let result = Machine::new(Config::default())
            .confirm_on_stop(clock.as_ref(), probe.as_ref(), leader_rx, &mut shutdown, |s| seen.push(s.clone()))
            .await;
        assert_eq!(result, State::Confirmed);
        assert!(seen.contains(&State::Confirming));
    }

    #[tokio::test]
    async fn late_leader_exit_during_stop_unconfirmed_still_confirms() {
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![Some(vec![111]), Some(vec![111]), Some(vec![])], Some(vec![])));
        let (leader_tx, leader_rx) = oneshot::channel();
        let (_tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            let result = Machine::new(Config::default())
                .confirm_on_stop(c.as_ref(), p.as_ref(), leader_rx, &mut shutdown, |s| seen.push(s.clone()))
                .await;
            (result, seen)
        });

        while clock.now() < Duration::from_secs(5) {
            tokio::task::yield_now().await;
            clock.advance_to_next();
        }
        let _ = leader_tx.send(());
        let (result, seen) = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::Confirmed);
        assert!(seen.iter().any(|s| matches!(s, State::Unconfirmed { reason, .. } if reason == STOP_UNCONFIRMED)));
    }

    #[tokio::test]
    async fn concurrent_recheck_requests_coalesce_without_overlapping_probes() {
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![Some(vec![55]); 12], Some(vec![])).with_delay(Duration::from_millis(200)));
        let (_tx, mut shutdown) = watch::channel(false);
        let (recheck_tx, mut recheck_rx) = watch::channel(0u64);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            Machine::new(Config::default())
                .confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, Some(&mut recheck_rx), |_| {})
                .await
        });

        while clock.now() < Duration::from_millis(1200) {
            tokio::task::yield_now().await;
            clock.advance_to_next();
        }
        for n in 1..=5 {
            let _ = recheck_tx.send(n);
        }
        let result = drive_to_completion(&clock, handle).await;
        assert_eq!(result, State::Confirmed);
        assert!(probe.checks() <= 16, "checks={}", probe.checks());
    }

    #[tokio::test]
    async fn shutdown_and_expiry_timer_at_exact_same_instant_settle_cleanly() {
        // Race 3: shutdown fires at the exact 61 s expiry boundary (1 s quick + 60 s limit).
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::new(clock.clone(), vec![], Some(vec![8888])));
        let (tx, mut shutdown) = watch::channel(false);
        let (c, p) = (clock.clone(), probe.clone());
        let handle = tokio::spawn(async move {
            Machine::new(Config::default()).confirm_after_leader_exit(c.as_ref(), p.as_ref(), &mut shutdown, None, |_| {}).await
        });

        let target = CONFIRM_QUICK + EXIT_CONFIRM_LIMIT;
        while clock.now() + Duration::from_secs(2) < target {
            tokio::task::yield_now().await;
            clock.advance_to_next();
        }
        // Advance straight to the exact expiry instant and fire shutdown simultaneously.
        let rem = target.saturating_sub(clock.now());
        let _ = tx.send(true);
        clock.advance(rem);
        let result = drive_to_completion(&clock, handle).await;
        assert!(matches!(result, State::Abandoned { .. } | State::ShutdownAbandoned { .. }), "{result:?}");
    }

    fn test_state(tag: &str) -> (crate::util::TestDir, Shared) {
        let dir = crate::util::test_dir(tag);
        let db = crate::db::Db::start(crate::db::open_database(&dir).unwrap().conn);
        let hub = Arc::new(crate::server::Hub::default());
        let state = Arc::new(AppState {
            access: crate::access::Access::new(0, false),
            db,
            secrets: Arc::new(crate::secret::SecretBox::new(dir.join("secret.key"))),
            pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
            hub,
            installs: crate::install::Installs::default(),
            home: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
            workspace: dir.to_string_lossy().into_owned(),
            ui: None,
            cli_store: std::sync::RwLock::new(vec![]),
            first_installed_cli: "claude".into(),
            orchestrator: crate::orchestrator::Orchestrator::default(),
            quotas: crate::quota::Tracker::load(&dir),
            skills: crate::skills::Library::open(&dir),
            relays: crate::relays::Cache::default(),
            code_index: crate::code_index::Indexer::default(),
        });
        (dir, state)
    }

    #[test]
    fn attempt_restart_generation_ignores_stale_confirmation_updates() {
        // Race 4: thread restarts (attempt + 1) while an old confirmation handle tries to update.
        let (_dir, state) = test_state("exit-confirm-gen");
        let tid = format!("thread-gen-{}", util::uuid_prefix(8));
        let gen1 = register(&state, &tid, Target::default());
        assert!(mark_unconfirmed(&state, &tid, gen1, 1000, EXIT_UNCONFIRMED, &[101], Some(Containment::Job)).is_some());

        let gen2 = register(&state, &tid, Target::default());
        assert_ne!(gen1, gen2);
        let mut node = json!({"id": tid});
        overlay_thread(&mut node);
        assert!(node.get("exitConfirmation").is_none(), "new attempt must clear stale overlay");

        assert!(mark_unconfirmed(&state, &tid, gen1, 2000, EXIT_UNCONFIRMED, &[101], None).is_none());
        assert!(!mark_abandoned(
            &state,
            &tid,
            AbandonTransition {
                generation: gen1,
                since_ms: 2000,
                reason: "old",
                pids: &[101],
                containment: None,
                quarantined_path: Some("/old"),
            },
        ));
        mark_confirmed(&tid, gen1);

        assert!(mark_unconfirmed(&state, &tid, gen2, 3000, EXIT_UNCONFIRMED, &[202], Some(Containment::Subreaper)).is_some());
        let mut node2 = json!({"id": tid});
        overlay_thread(&mut node2);
        assert_eq!(node2["exitConfirmation"]["state"], json!("unconfirmed"));
        assert_eq!(node2["exitConfirmation"]["pids"], json!([202]));
        assert_eq!(node2["exitConfirmation"]["containment"], json!("subreaper"));

        mark_confirmed(&tid, gen2);
        let mut node3 = json!({"id": tid});
        overlay_thread(&mut node3);
        assert!(node3.get("exitConfirmation").is_none());
        clear_for_test(&state);
    }

    #[tokio::test]
    async fn confirmation_for_deleted_thread_does_not_emit_or_leak() {
        // Race 2: thread is deleted before confirmation finishes; update_thread returns None (no
        // phantom THREAD_UPDATED), and mark_confirmed cleans up the overlay cleanly.
        let (_dir, state) = test_state("exit-confirm-deleted");
        let tid = format!("thread-del-{}", util::uuid_prefix(8));
        let generation = register(&state, &tid, Target::default());
        let line = mark_unconfirmed(&state, &tid, generation, 1000, EXIT_UNCONFIRMED, &[555], Some(Containment::Group)).unwrap();
        let updated = super::super::managed::update_thread(&state, &tid, json!({"latestLine": line})).await;
        assert!(updated.is_none(), "deleted thread must not be resurrected or broadcast");
        mark_confirmed(&tid, generation);
        let mut node = json!({"id": tid});
        overlay_thread(&mut node);
        assert!(node.get("exitConfirmation").is_none());
        clear_for_test(&state);
    }

    #[tokio::test]
    async fn abandon_all_only_quarantines_still_unconfirmed_records() {
        // Ruling (2): abandon_all only touches records still active after settle, and quarantines
        // their managed work trees with kind=shutdown; confirmed records are not quarantined.
        let (dir, state) = test_state("exit-confirm-abandon-all");
        let wt_confirmed = dir.join("worktrees").join("s1").join("t-ok");
        let wt_stuck = dir.join("worktrees").join("s1").join("t-stuck");
        std::fs::create_dir_all(&wt_confirmed).unwrap();
        std::fs::create_dir_all(&wt_stuck).unwrap();

        let ok_target = Target {
            path: wt_confirmed.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-ok".into()),
            thread_id: Some("t-ok".into()),
        };
        let stuck_target = Target {
            path: wt_stuck.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-stuck".into()),
            thread_id: Some("t-stuck".into()),
        };

        let tid_ok = format!("t-ok-{}", util::uuid_prefix(8));
        let tid_stuck = format!("t-stuck-{}", util::uuid_prefix(8));
        let gen_ok = register(&state, &tid_ok, ok_target);
        let gen_stuck = register(&state, &tid_stuck, stuck_target);
        mark_confirmed(&tid_ok, gen_ok);
        assert!(mark_unconfirmed(&state, &tid_stuck, gen_stuck, 1000, EXIT_UNCONFIRMED, &[4321], Some(Containment::Job)).is_some());

        abandon_all(&state).await;
        assert!(is_shutdown_abandoned(&state));
        assert!(mark_unconfirmed(&state, &tid_stuck, gen_stuck, 2000, EXIT_UNCONFIRMED, &[4321], None).is_none());

        let worktrees = crate::worktree::Worktrees::new(&state.data_dir);
        assert!(!worktrees.is_quarantined(&wt_confirmed).await, "confirmed worktree must not be quarantined");
        assert!(worktrees.is_quarantined(&wt_stuck).await, "still-unconfirmed worktree must be quarantined on shutdown");
        let _ = worktrees.quarantine_list().remove(&wt_stuck).await;
        clear_for_test(&state);
    }

    #[test]
    fn overlay_session_applies_exit_confirmation_to_matching_threads() {
        let (_dir, state) = test_state("exit-confirm-overlay-session");
        let tid = format!("t-ov-{}", util::uuid_prefix(8));
        let generation = register(&state, &tid, Target::default());
        assert!(mark_unconfirmed(&state, &tid, generation, 1234, EXIT_UNCONFIRMED, &[99], Some(Containment::Degraded)).is_some());
        let mut detail = json!({
            "session": {"id": "s1"},
            "threads": [{"id": tid, "status": "RUNNING"}, {"id": "other-thread", "status": "DONE"}],
        });
        overlay_session(&mut detail);
        assert_eq!(detail["threads"][0]["exitConfirmation"]["state"], json!("unconfirmed"));
        assert_eq!(detail["threads"][0]["exitConfirmation"]["pids"], json!([99]));
        assert_eq!(detail["threads"][0]["exitConfirmation"]["containment"], json!("degraded"));
        assert_eq!(detail["threads"][0]["exitConfirmation"]["retryMs"], json!(2000));
        assert_eq!(detail["threads"][0]["exitConfirmation"]["timeoutMs"], json!(60000));
        assert!(detail["threads"][1].get("exitConfirmation").is_none());
        clear_for_test(&state);
    }
}
