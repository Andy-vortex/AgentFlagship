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
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use contain::common::Containment;
use serde_json::{Map, Value, json};

use crate::logging;
use crate::pty::Watched;
use crate::server::{AppState, Shared};
use crate::worktree_quarantine::{self, Kind, Target};

/// Retry interval while exit confirmation is unconfirmed (2 s, TS `EXIT_CONFIRM_RETRY_MS`).
pub const EXIT_CONFIRM_RETRY: Duration = contain::common::EXIT_CONFIRM_RETRY;
/// Maximum time spent in `Unconfirmed` before abandoning and quarantining (60 s, TS `EXIT_CONFIRM_TIMEOUT_MS`).
pub const EXIT_CONFIRM_LIMIT: Duration = contain::common::EXIT_CONFIRM_LIMIT;
/// Upper bound `abandon_all` waits for each terminal's last forced kill and member list.
const ABANDON_WAIT: Duration = crate::shutdown::ABANDON_WAIT;
/// Reason written to the quarantine list when shutdown abandons an unconfirmed worker.
const SHUTDOWN_REASON: &str = "关机时执行器退出仍未确认";

/// Information persisted into `receipt.quarantine` when exit confirmation is abandoned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonedInfo {
    pub path: String,
    pub reason: String,
    pub pids: Vec<u32>,
    /// Whether `worktree_quarantine::quarantine` succeeded in recording the path.
    pub quarantined: bool,
}

/// Ownership token returned when a worker wins the atomic claim to transition an active record to
/// `Abandoned` (preventing concurrent double-quarantine with [`abandon_all`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimedAbandon {
    pub since_ms: i64,
    pub containment: Option<Containment>,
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

#[cfg(test)]
struct TestWatched {
    done: tokio::sync::watch::Receiver<Option<Arc<crate::pty::PtyExit>>>,
    abandoned: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AbandonWaitKind {
    Normal,
    Unconfirmed,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AbandonWaitRecord {
    pub thread_id: String,
    pub kind: AbandonWaitKind,
    pub wait: Duration,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LifecycleWaitRecord {
    pub limit: Duration,
    pub waitable: usize,
    pub skipped: usize,
    pub entered_timeout: bool,
    pub timed_out: bool,
}

struct ActiveRecord {
    generation: u64,
    target: Target,
    watched: Option<Arc<Watched>>,
    #[cfg(test)]
    test_watched: Option<TestWatched>,
    containment: Option<Containment>,
    since_ms: Option<i64>,
    last_reason: String,
    last_pids: Vec<u32>,
}

#[derive(Default)]
struct Store {
    instances: Vec<(u64, Weak<AppState>)>,
    next_instance_id: u64,
    active: HashMap<(u64, String), ActiveRecord>,
    overlays: HashMap<(u64, String), (u64, Value)>,
    shutdown_states: HashSet<u64>,
    next_gen: u64,
    #[cfg(test)]
    abandon_waits: HashMap<u64, Vec<AbandonWaitRecord>>,
    #[cfg(test)]
    lifecycle_waits: HashMap<u64, Vec<LifecycleWaitRecord>>,
}

impl Store {
    /// Drops all records belonging to `AppState` instances that have already been freed so heap
    /// address reuse can never leak shutdown flags or overlays into a later `AppState`.
    fn prune_dead(&mut self) {
        let mut dead = Vec::new();
        self.instances.retain(|(id, weak)| {
            if weak.strong_count() > 0 {
                true
            } else {
                dead.push(*id);
                false
            }
        });
        if dead.is_empty() {
            return;
        }
        for id in &dead {
            self.shutdown_states.remove(id);
            #[cfg(test)]
            {
                self.abandon_waits.remove(id);
                self.lifecycle_waits.remove(id);
            }
        }
        self.active.retain(|(inst, _), _| !dead.contains(inst));
        self.overlays.retain(|(inst, _), _| !dead.contains(inst));
    }

    fn find_instance_id(&mut self, state: &Shared) -> Option<u64> {
        self.prune_dead();
        let needle = Arc::downgrade(state);
        self.instances.iter().find(|(_, weak)| weak.ptr_eq(&needle)).map(|(id, _)| *id)
    }

    fn instance_id(&mut self, state: &Shared) -> u64 {
        if let Some(id) = self.find_instance_id(state) {
            return id;
        }
        self.next_instance_id = self.next_instance_id.wrapping_add(1).max(1);
        let id = self.next_instance_id;
        self.instances.push((id, Arc::downgrade(state)));
        id
    }
}

static STATE: LazyLock<Mutex<Store>> = LazyLock::new(Mutex::default);

fn lock_store() -> std::sync::MutexGuard<'static, Store> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Registers a worker attempt as active for exit confirmation and clears any previous overlay for
/// this thread (e.g. from an earlier attempt). Returns a monotonic generation token that guards
/// all subsequent state updates for this attempt.
pub fn register(state: &Shared, thread_id: &str, target: Target, watched: Option<Arc<Watched>>) -> u64 {
    let mut store = lock_store();
    let inst = store.instance_id(state);
    store.next_gen = store.next_gen.wrapping_add(1).max(1);
    let generation = store.next_gen;
    let key = (inst, thread_id.to_string());
    store.overlays.remove(&key);
    store.active.insert(
        key,
        ActiveRecord {
            generation,
            target,
            watched,
            #[cfg(test)]
            test_watched: None,
            containment: None,
            since_ms: None,
            last_reason: String::new(),
            last_pids: Vec::new(),
        },
    );
    generation
}

/// Registers a test-only active record backed by a virtual watch channel instead of a real PTY.
#[cfg(test)]
pub(crate) fn register_pending_for_test(
    state: &Shared,
    thread_id: &str,
    target: Target,
    done: tokio::sync::watch::Receiver<Option<Arc<crate::pty::PtyExit>>>,
    abandoned: Arc<std::sync::atomic::AtomicBool>,
) -> u64 {
    let mut store = lock_store();
    let inst = store.instance_id(state);
    store.next_gen = store.next_gen.wrapping_add(1).max(1);
    let generation = store.next_gen;
    let key = (inst, thread_id.to_string());
    store.overlays.remove(&key);
    store.active.insert(
        key,
        ActiveRecord {
            generation,
            target,
            watched: None,
            test_watched: Some(TestWatched { done, abandoned }),
            containment: None,
            since_ms: None,
            last_reason: String::new(),
            last_pids: Vec::new(),
        },
    );
    generation
}

/// Whether `(state, thread_id)` is already in the `Unconfirmed` state.
pub fn is_unconfirmed(state: &Shared, thread_id: &str) -> bool {
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return false };
    store.active.get(&(inst, thread_id.to_string())).is_some_and(|r| r.since_ms.is_some())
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
    let retry_ms = EXIT_CONFIRM_RETRY.as_millis() as u64;
    let timeout_ms = EXIT_CONFIRM_LIMIT.as_millis() as u64;
    let line = format_unconfirmed_line(reason, pids, retry_ms, timeout_ms);
    let mut store = lock_store();
    let inst = store.find_instance_id(state)?;
    if store.shutdown_states.contains(&inst) {
        return None;
    }
    let key = (inst, thread_id.to_string());
    let record = store.active.get_mut(&key)?;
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
    store.overlays.insert(key, (generation, overlay));
    Some(line)
}

/// Marks `(thread_id, generation)` as confirmed: removes its active record and clears its
/// `exitConfirmation` overlay so subsequent `THREAD_UPDATED` and `session_detail` omit the field.
pub fn mark_confirmed(state: &Shared, thread_id: &str, generation: u64) {
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return };
    let key = (inst, thread_id.to_string());
    if store.active.get(&key).is_some_and(|r| r.generation == generation) {
        store.active.remove(&key);
    }
    if store.overlays.get(&key).is_some_and(|(g, _)| *g == generation) {
        store.overlays.remove(&key);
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

/// Atomically claims the active record for `(thread_id, generation)` before running quarantine I/O.
/// Returns `Some(ClaimedAbandon)` if this caller won the transition and owns quarantining the
/// worktree, or `None` if [`abandon_all`] or a newer attempt already claimed the record.
pub fn claim_abandoned(
    state: &Shared,
    thread_id: &str,
    generation: u64,
    fallback_since_ms: i64,
    containment: Option<Containment>,
) -> Option<ClaimedAbandon> {
    let mut store = lock_store();
    let inst = store.find_instance_id(state)?;
    if store.shutdown_states.contains(&inst) {
        return None;
    }
    let key = (inst, thread_id.to_string());
    if !store.active.get(&key).is_some_and(|r| r.generation == generation) {
        return None;
    }
    let record = store.active.remove(&key)?;
    Some(ClaimedAbandon { since_ms: record.since_ms.unwrap_or(fallback_since_ms), containment: containment.or(record.containment) })
}

/// Publishes the `abandoned` overlay after [`claim_abandoned`] won and quarantine completed.
/// No-op if shutdown started or a newer attempt registered in the meantime.
pub fn publish_abandoned_overlay(state: &Shared, thread_id: &str, transition: AbandonTransition<'_>) {
    let retry_ms = EXIT_CONFIRM_RETRY.as_millis() as u64;
    let timeout_ms = EXIT_CONFIRM_LIMIT.as_millis() as u64;
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return };
    if store.shutdown_states.contains(&inst) {
        return;
    }
    let key = (inst, thread_id.to_string());
    if store.active.get(&key).is_some_and(|r| r.generation > transition.generation) {
        return;
    }
    if store.overlays.get(&key).is_some_and(|(g, _)| *g > transition.generation) {
        return;
    }
    let overlay = build_overlay(OverlayFields {
        state: "abandoned",
        reason: transition.reason,
        pids: transition.pids,
        outsiders: None,
        since_ms: transition.since_ms,
        retry_ms,
        timeout_ms,
        containment: transition.containment,
        quarantined_path: transition.quarantined_path,
    });
    store.overlays.insert(key, (transition.generation, overlay));
}

/// Atomically claims `(thread_id, generation)` as abandoned and publishes its overlay.
/// Returns `true` if this call won the transition, or `false` if shutdown (`abandon_all`) or a
/// newer attempt already claimed the record.
#[cfg(test)]
pub fn mark_abandoned(state: &Shared, thread_id: &str, transition: AbandonTransition<'_>) -> bool {
    let Some(claimed) = claim_abandoned(state, thread_id, transition.generation, transition.since_ms, transition.containment) else {
        return false;
    };
    publish_abandoned_overlay(
        state,
        thread_id,
        AbandonTransition {
            generation: transition.generation,
            since_ms: claimed.since_ms,
            reason: transition.reason,
            pids: transition.pids,
            containment: claimed.containment,
            quarantined_path: transition.quarantined_path,
        },
    );
    true
}

/// Whether `abandon_all` has already run for this `AppState`.
pub fn is_shutdown_abandoned(state: &Shared) -> bool {
    let mut store = lock_store();
    store.find_instance_id(state).is_some_and(|inst| store.shutdown_states.contains(&inst))
}

/// Lays per-thread usage (`usage::overlay_thread`), `paused`, `pausedAt`, `partlyPaused`, `memberRun` and `exitConfirmation` over a `ThreadNode`.
/// Called from `managed::emit_thread` (`THREAD_UPDATED`), `control::intervene`, and
/// [`overlay_session`] (`routes.rs` & `server.rs` `session_detail` call sites).
pub fn overlay_thread(state: &Shared, thread: &mut Value) {
    super::usage::overlay_thread(thread);
    let Some(id) = thread["id"].as_str().map(str::to_string) else { return };
    if let Some(since) = state.pty.paused_at(&id) {
        thread["paused"] = json!(true);
        thread["pausedAt"] = json!(since);
    }
    if let Some(partly) = state.pty.partly_paused(&id) {
        thread["partlyPaused"] = json!({ "pids": partly.left, "reason": partly.why });
    }
    if let Some(run) = state.pty.run_at_work(&id) {
        thread["memberRun"] = json!(run);
    }
    let overlay = {
        let mut store = lock_store();
        store.find_instance_id(state).and_then(|inst| store.overlays.get(&(inst, id)).map(|(_, v)| v.clone()))
    };
    if let (Some(overlay), Some(map)) = (overlay, thread.as_object_mut()) {
        map.insert("exitConfirmation".into(), overlay);
    }
}

/// Applies [`overlay_thread`] to every thread inside a `SessionDetail` JSON object.
pub fn overlay_session(state: &Shared, detail: &mut Value) {
    if let Some(threads) = detail.get_mut("threads").and_then(Value::as_array_mut) {
        for thread in threads {
            overlay_thread(state, thread);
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
#[cfg(test)]
pub async fn abandon_all(state: &Shared) {
    abandon_all_with_waits(state, ABANDON_WAIT, crate::shutdown::ABANDON_UNCONFIRMED_WAIT).await;
}

/// Budgeted shutdown step 4: bounds waiting by `budget.for_abandon(...)`, uses the short wait
/// (`ABANDON_UNCONFIRMED_WAIT`) for workers already known to be `Unconfirmed`, and never skips
/// the last kill, quarantine write, or marking records finished.
pub async fn abandon_all_with_budget(state: &Shared, budget: crate::shutdown::ShutdownBudget) {
    let normal_wait = budget.for_abandon(ABANDON_WAIT);
    let unconfirmed_wait = budget.for_abandon(crate::shutdown::ABANDON_UNCONFIRMED_WAIT);
    abandon_all_with_waits(state, normal_wait, unconfirmed_wait).await;
}

#[cfg(test)]
async fn abandon_all_with_wait(state: &Shared, wait: Duration) {
    abandon_all_with_waits(state, wait, wait).await;
}

async fn abandon_all_with_waits(state: &Shared, normal_wait: Duration, unconfirmed_wait: Duration) {
    let remaining: Vec<(String, ActiveRecord)> = {
        let mut store = lock_store();
        let inst = store.instance_id(state);
        store.shutdown_states.insert(inst);
        let keys: Vec<(u64, String)> = store.active.keys().filter(|(i, _)| *i == inst).cloned().collect();
        let mut drained = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(rec) = store.active.remove(&key) {
                drained.push((key.1, rec));
            }
        }
        drained
    };
    if remaining.is_empty() {
        return;
    }
    for (tid, rec) in &remaining {
        if let Some(watched) = &rec.watched {
            watched.abandon();
        } else {
            #[cfg(test)]
            if let Some(tw) = &rec.test_watched {
                tw.abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
                continue;
            }
            state.pty.abandon(tid);
        }
    }
    let results = futures_util::future::join_all(remaining.into_iter().map(|(tid, rec)| {
        let state = state.clone();
        let wait = if rec.since_ms.is_some() { unconfirmed_wait } else { normal_wait };
        record_abandon_wait(&state, &tid, rec.since_ms.is_some(), wait);
        async move {
            #[cfg(test)]
            let test_watched = rec.test_watched;
            let (confirmed, pids) = {
                #[cfg(test)]
                let from_test = if let Some(mut tw) = test_watched {
                    let outcome = tokio::time::timeout(wait, async {
                        loop {
                            if let Some(exit) = tw.done.borrow().clone() {
                                return Some(exit);
                            }
                            if tw.done.changed().await.is_err() {
                                return tw.done.borrow().clone();
                            }
                        }
                    })
                    .await;
                    Some(match outcome {
                        Ok(Some(exit)) if !exit.abandoned => (true, Vec::new()),
                        Ok(Some(exit)) => {
                            let pids = if !exit.survivors.is_empty() { exit.survivors.clone() } else { rec.last_pids.clone() };
                            (false, pids)
                        }
                        _ => (false, rec.last_pids.clone()),
                    })
                } else {
                    None
                };
                #[cfg(not(test))]
                let from_test: Option<(bool, Vec<u32>)> = None;

                if let Some(pair) = from_test {
                    pair
                } else if let Some(watched) = &rec.watched {
                    match tokio::time::timeout(wait, watched.wait()).await {
                        Ok((exit, _)) if !exit.abandoned => (true, Vec::new()),
                        Ok((exit, _)) => {
                            let pids = if !exit.survivors.is_empty() { exit.survivors.clone() } else { rec.last_pids.clone() };
                            (false, pids)
                        }
                        Err(_) => (false, rec.last_pids.clone()),
                    }
                } else if state.pty.has(&tid) {
                    match tokio::time::timeout(wait, state.pty.wait(&tid)).await {
                        Ok(Some(exit)) if !exit.abandoned => (true, Vec::new()),
                        Ok(Some(exit)) => {
                            let pids = if !exit.survivors.is_empty() { exit.survivors.clone() } else { rec.last_pids.clone() };
                            (false, pids)
                        }
                        Ok(None) => (rec.since_ms.is_none(), rec.last_pids.clone()),
                        Err(_) => (false, rec.last_pids.clone()),
                    }
                } else {
                    // Terminal handle is already gone from `pty`: if this record never entered
                    // `Unconfirmed`, it already finished cleanly; only quarantine if it was known
                    // unconfirmed.
                    (rec.since_ms.is_none(), rec.last_pids.clone())
                }
            };
            if !confirmed {
                let reason = if rec.last_reason.is_empty() { SHUTDOWN_REASON.to_string() } else { rec.last_reason.clone() };
                let quarantined = worktree_quarantine::quarantine(&state, &rec.target, Kind::Shutdown, &reason, &pids).await;
                let message = if quarantined {
                    "关机收尾放弃未确认的执行器，工作树已写入隔离清单"
                } else {
                    "关机收尾放弃未确认的执行器，工作树写入隔离清单失败"
                };
                logging::warn(
                    "DISPATCH",
                    message,
                    json!({
                        "threadId": tid,
                        "path": rec.target.path.to_string_lossy(),
                        "pids": pids,
                        "reason": reason,
                        "quarantined": quarantined,
                    }),
                );
            }
        }
    }))
    .await;
    let _ = results;
}

#[cfg(test)]
fn record_abandon_wait(state: &Shared, thread_id: &str, is_unconfirmed: bool, wait: Duration) {
    let mut store = lock_store();
    let inst = store.instance_id(state);
    store.abandon_waits.entry(inst).or_default().push(AbandonWaitRecord {
        thread_id: thread_id.to_string(),
        kind: if is_unconfirmed { AbandonWaitKind::Unconfirmed } else { AbandonWaitKind::Normal },
        wait,
    });
}

#[cfg(not(test))]
#[inline(always)]
fn record_abandon_wait(_state: &Shared, _thread_id: &str, _is_unconfirmed: bool, _wait: Duration) {}

/// Returns the per-record wait kinds and durations recorded by `abandon_all_with_waits` for this `AppState`.
#[cfg(test)]
pub(crate) fn abandon_waits_for_test(state: &Shared) -> Vec<AbandonWaitRecord> {
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return Vec::new() };
    store.abandon_waits.get(&inst).cloned().unwrap_or_default()
}

/// Records the actual outcome of `control::wait_for_tracked` for this `AppState`.
#[cfg(test)]
pub(crate) fn record_lifecycle_wait_for_test(
    state: &Shared,
    limit: Duration,
    waitable: usize,
    skipped: usize,
    entered_timeout: bool,
    timed_out: bool,
) {
    let mut store = lock_store();
    let inst = store.instance_id(state);
    store.lifecycle_waits.entry(inst).or_default().push(LifecycleWaitRecord { limit, waitable, skipped, entered_timeout, timed_out });
}

/// Drains and returns the `control::wait_for_tracked` records since the last drain for this `AppState`.
#[cfg(test)]
pub(crate) fn take_lifecycle_waits_for_test(state: &Shared) -> Vec<LifecycleWaitRecord> {
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return Vec::new() };
    store.lifecycle_waits.remove(&inst).unwrap_or_default()
}

/// Drops test-only records for a given `AppState` (keeps tests isolated without leaking `STATE`).
#[cfg(test)]
pub(crate) fn clear_for_test(state: &Shared) {
    let mut store = lock_store();
    let Some(inst) = store.find_instance_id(state) else { return };
    store.active.retain(|(i, _), _| *i != inst);
    store.overlays.retain(|(i, _), _| *i != inst);
    store.shutdown_states.remove(&inst);
    store.abandon_waits.remove(&inst);
    store.lifecycle_waits.remove(&inst);
    store.instances.retain(|(i, _)| *i != inst);
}

#[cfg(test)]
pub(crate) fn test_state(tag: &str) -> (crate::util::TestDir, Shared) {
    test_state_with_pty(tag, crate::pty::PtyManager::new)
}

#[cfg(test)]
pub(crate) fn test_state_with_pty(
    tag: &str,
    make: impl FnOnce(crate::pty::PtyEvents) -> crate::pty::PtyManager,
) -> (crate::util::TestDir, Shared) {
    let dir = crate::util::test_dir(tag);
    let state = test_state_in(&dir, make);
    (dir, state)
}

/// A state on `dir`; a second one on the same folder stands for another kernel process.
#[cfg(test)]
pub(crate) fn test_state_in(dir: &std::path::Path, make: impl FnOnce(crate::pty::PtyEvents) -> crate::pty::PtyManager) -> Shared {
    let db = crate::db::Db::start(crate::db::open_database(dir).unwrap().conn);
    let hub = Arc::new(crate::server::Hub::default());
    let pty = make(crate::server::pty_events(hub.clone()));
    Arc::new(AppState {
        access: crate::access::Access::new(0, false),
        db,
        secrets: Arc::new(crate::secret::SecretBox::new(dir.join("secret.key"))),
        pty,
        hub,
        installs: crate::install::Installs::default(),
        home: dir.to_path_buf(),
        data_dir: dir.to_path_buf(),
        workspace: dir.to_string_lossy().into_owned(),
        ui: None,
        cli_store: std::sync::RwLock::new(vec![]),
        first_installed_cli: "claude".into(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::load(dir),
        skills: crate::skills::Library::open(dir),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    })
}

#[cfg(test)]
#[path = "exit_confirm_tests.rs"]
mod tests;
