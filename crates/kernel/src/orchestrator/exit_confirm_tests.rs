use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{oneshot, watch};

use super::*;
use crate::pty::{CONFIRM_QUICK, EXIT_UNCONFIRMED, EXIT_UNSURE, STOP_UNCONFIRMED, exit_reason};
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
        let state = State::Unconfirmed { since_ms, reason: exit_reason(&last_pids).into(), pids: last_pids.clone() };
        on_state(&state);

        let mut seen_recheck = recheck.as_ref().map(|r| *r.borrow()).unwrap_or(0);
        loop {
            let now = clock.now();
            if *shutdown.borrow() {
                return self.shutdown_abandon(probe, &mut on_state).await;
            }
            if now >= deadline {
                let abandoned = State::Abandoned { reason: exit_reason(&last_pids).into(), pids: last_pids };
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
                let abandoned = State::Abandoned { reason: exit_reason(&last_pids).into(), pids: last_pids };
                on_state(&abandoned);
                return abandoned;
            }
            let next = State::Unconfirmed { since_ms, reason: exit_reason(&last_pids).into(), pids: last_pids.clone() };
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
    assert_eq!(result, State::Abandoned { reason: EXIT_UNSURE.into(), pids: vec![] });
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

#[test]
fn attempt_restart_generation_ignores_stale_confirmation_updates() {
    // Race 4: thread restarts (attempt + 1) while an old confirmation handle tries to update.
    let (_dir, state) = test_state("exit-confirm-gen");
    let tid = format!("thread-gen-{}", util::uuid_prefix(8));
    let gen1 = register(&state, &tid, Target::default(), None);
    assert!(mark_unconfirmed(&state, &tid, gen1, 1000, EXIT_UNCONFIRMED, &[101], Some(Containment::Job)).is_some());

    let gen2 = register(&state, &tid, Target::default(), None);
    assert_ne!(gen1, gen2);
    let mut node = json!({"id": tid});
    overlay_thread(&state, &mut node);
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
    mark_confirmed(&state, &tid, gen1);

    assert!(mark_unconfirmed(&state, &tid, gen2, 3000, EXIT_UNCONFIRMED, &[202], Some(Containment::Subreaper)).is_some());
    let mut node2 = json!({"id": tid});
    overlay_thread(&state, &mut node2);
    assert_eq!(node2["exitConfirmation"]["state"], json!("unconfirmed"));
    assert_eq!(node2["exitConfirmation"]["pids"], json!([202]));
    assert_eq!(node2["exitConfirmation"]["containment"], json!("subreaper"));

    mark_confirmed(&state, &tid, gen2);
    let mut node3 = json!({"id": tid});
    overlay_thread(&state, &mut node3);
    assert!(node3.get("exitConfirmation").is_none());
    clear_for_test(&state);
}

#[tokio::test]
async fn confirmation_for_deleted_thread_does_not_emit_or_leak() {
    // Race 2: thread is deleted before confirmation finishes; update_thread returns None (no
    // phantom THREAD_UPDATED), and mark_confirmed cleans up the overlay cleanly.
    let (_dir, state) = test_state("exit-confirm-deleted");
    let tid = format!("thread-del-{}", util::uuid_prefix(8));
    let generation = register(&state, &tid, Target::default(), None);
    let line = mark_unconfirmed(&state, &tid, generation, 1000, EXIT_UNCONFIRMED, &[555], Some(Containment::Group)).unwrap();
    let updated = super::super::managed::update_thread(&state, &tid, json!({"latestLine": line})).await;
    assert!(updated.is_none(), "deleted thread must not be resurrected or broadcast");
    mark_confirmed(&state, &tid, generation);
    let mut node = json!({"id": tid});
    overlay_thread(&state, &mut node);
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
    let gen_ok = register(&state, &tid_ok, ok_target, None);
    let gen_stuck = register(&state, &tid_stuck, stuck_target, None);
    mark_confirmed(&state, &tid_ok, gen_ok);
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
    let generation = register(&state, &tid, Target::default(), None);
    assert!(mark_unconfirmed(&state, &tid, generation, 1234, EXIT_UNCONFIRMED, &[99], Some(Containment::Degraded)).is_some());
    let mut detail = json!({
        "session": {"id": "s1"},
        "threads": [{"id": tid, "status": "RUNNING"}, {"id": "other-thread", "status": "DONE"}],
    });
    overlay_session(&state, &mut detail);
    assert_eq!(detail["threads"][0]["exitConfirmation"]["state"], json!("unconfirmed"));
    assert_eq!(detail["threads"][0]["exitConfirmation"]["pids"], json!([99]));
    assert_eq!(detail["threads"][0]["exitConfirmation"]["containment"], json!("degraded"));
    assert_eq!(detail["threads"][0]["exitConfirmation"]["retryMs"], json!(2000));
    assert_eq!(detail["threads"][0]["exitConfirmation"]["timeoutMs"], json!(60000));
    assert!(detail["threads"][1].get("exitConfirmation").is_none());
    clear_for_test(&state);
}

#[tokio::test]
async fn abandon_all_and_claim_abandoned_race_only_one_winner_quarantines() {
    // Must-fix #2: whoever atomically removes the active record performs quarantine; the
    // losing side does nothing.
    // Case A: worker claims first, then abandon_all runs -> abandon_all sees nothing to quarantine.
    let (dir_a, state_a) = test_state("exit-confirm-race-a");
    let wt_a = dir_a.join("worktrees").join("s1").join("t-race-a");
    std::fs::create_dir_all(&wt_a).unwrap();
    let target_a = Target {
        path: wt_a.clone(),
        workspace_path: dir_a.to_path_buf(),
        branch_name: Some("agentoffice/t-race-a".into()),
        thread_id: Some("t-race-a".into()),
    };
    let gen_a = register(&state_a, "t-race-a", target_a, None);
    assert!(mark_unconfirmed(&state_a, "t-race-a", gen_a, 1000, EXIT_UNCONFIRMED, &[111], Some(Containment::Job)).is_some());
    let claimed = claim_abandoned(&state_a, "t-race-a", gen_a, 2000, None);
    assert!(claimed.is_some());
    assert_eq!(claimed.unwrap().since_ms, 1000);
    // Second claim by worker or abandon_all cannot also win.
    assert!(claim_abandoned(&state_a, "t-race-a", gen_a, 2000, None).is_none());
    abandon_all(&state_a).await;
    let worktrees_a = crate::worktree::Worktrees::new(&state_a.data_dir);
    assert!(!worktrees_a.is_quarantined(&wt_a).await, "abandon_all must not quarantine a record already claimed by worker");
    clear_for_test(&state_a);

    // Case B: abandon_all runs first, then worker tries to claim -> worker loses and skips quarantine.
    let (dir_b, state_b) = test_state("exit-confirm-race-b");
    let wt_b = dir_b.join("worktrees").join("s1").join("t-race-b");
    std::fs::create_dir_all(&wt_b).unwrap();
    let target_b = Target {
        path: wt_b.clone(),
        workspace_path: dir_b.to_path_buf(),
        branch_name: Some("agentoffice/t-race-b".into()),
        thread_id: Some("t-race-b".into()),
    };
    let gen_b = register(&state_b, "t-race-b", target_b, None);
    assert!(mark_unconfirmed(&state_b, "t-race-b", gen_b, 1000, EXIT_UNCONFIRMED, &[222], Some(Containment::Job)).is_some());
    abandon_all(&state_b).await;
    assert!(claim_abandoned(&state_b, "t-race-b", gen_b, 2000, None).is_none(), "worker must lose claim after abandon_all");
    let worktrees_b = crate::worktree::Worktrees::new(&state_b.data_dir);
    assert!(worktrees_b.is_quarantined(&wt_b).await, "abandon_all won and quarantined wt_b");
    let _ = worktrees_b.quarantine_list().remove(&wt_b).await;
    clear_for_test(&state_b);
}

#[tokio::test]
async fn abandon_all_does_not_quarantine_terminal_already_confirmed_and_removed_from_pty() {
    // Must-fix #3: when a real terminal has already exited and been confirmed (so `pty.has` is
    // false and `pty.wait` would return `None`), `abandon_all` must read the confirmed exit
    // via the stored `Watched` handle and must NOT mis-quarantine the worktree.
    let (dir, state) = test_state("exit-confirm-already-done");
    let wt = dir.join("worktrees").join("s1").join("t-done");
    std::fs::create_dir_all(&wt).unwrap();
    let tid = format!("t-done-{}", util::uuid_prefix(8));
    #[cfg(windows)]
    let spec = crate::pty::PtySpec::new(&tid, "s1", "cmd.exe", vec!["/C".into(), "exit".into(), "0".into()], wt.clone());
    #[cfg(not(windows))]
    let spec = crate::pty::PtySpec::new(&tid, "s1", "true", vec![], wt.clone());
    let (_, watched) = state.pty.create_watched(spec).expect("spawn short-lived terminal");
    let watched = Arc::new(watched);
    let target = Target {
        path: wt.clone(),
        workspace_path: dir.to_path_buf(),
        branch_name: Some("agentoffice/t-done".into()),
        thread_id: Some(tid.clone()),
    };
    let _gen = register(&state, &tid, target, Some(watched.clone()));
    // Wait for the process to exit and be confirmed; deliberately do NOT call `mark_confirmed`
    // to simulate `abandon_all` racing ahead of the worker's post-wait bookkeeping.
    let (exit, _) = watched.wait().await;
    assert!(!exit.abandoned, "short-lived process should confirm cleanly");
    assert!(!state.pty.has(&tid), "terminal should already be removed from pty map");

    abandon_all(&state).await;
    let worktrees = crate::worktree::Worktrees::new(&state.data_dir);
    assert!(!worktrees.is_quarantined(&wt).await, "confirmed terminal removed from pty map must not be quarantined");
    clear_for_test(&state);
}

#[tokio::test]
async fn dropped_app_state_shutdown_flag_never_leaks_to_new_app_state() {
    // Must-fix #4: dropping an `AppState` after `abandon_all` (without `clear_for_test`) must
    // prune its monotonic instance ID so a later `AppState` never inherits shutdown state.
    let old_dir = {
        let (dir, state) = test_state("exit-confirm-drop-old");
        let _gen = register(&state, "t-drop", Target::default(), None);
        abandon_all(&state).await;
        assert!(is_shutdown_abandoned(&state));
        // Deliberately drop `state` without calling `clear_for_test`.
        dir
    };
    let (_new_dir, fresh_state) = test_state("exit-confirm-drop-new");
    assert!(!is_shutdown_abandoned(&fresh_state), "fresh AppState must not inherit shutdown flag");
    let gen_new = register(&fresh_state, "t-drop", Target::default(), None);
    assert!(mark_unconfirmed(&fresh_state, "t-drop", gen_new, 500, EXIT_UNCONFIRMED, &[42], None).is_some());
    clear_for_test(&fresh_state);
    drop(old_dir);
}

#[test]
fn multiple_app_states_with_same_thread_id_are_isolated_and_clear_for_test_clears_abandoned_overlay() {
    // Must-fix #5: concurrent `AppState` instances using the same thread ID must not see or
    // overwrite each other's active records or overlays, and `clear_for_test` must drop
    // already-abandoned overlays too.
    let (_dir1, state1) = test_state("exit-confirm-iso-1");
    let (_dir2, state2) = test_state("exit-confirm-iso-2");
    let tid = "shared-thread-id";

    let gen1 = register(&state1, tid, Target::default(), None);
    let gen2 = register(&state2, tid, Target::default(), None);
    assert!(mark_unconfirmed(&state1, tid, gen1, 100, EXIT_UNCONFIRMED, &[1001], Some(Containment::Job)).is_some());
    assert!(mark_abandoned(
        &state2,
        tid,
        AbandonTransition {
            generation: gen2,
            since_ms: 200,
            reason: "state2 abandoned",
            pids: &[2002],
            containment: Some(Containment::Group),
            quarantined_path: Some("/q/2"),
        },
    ));

    let mut node1 = json!({"id": tid});
    let mut node2 = json!({"id": tid});
    overlay_thread(&state1, &mut node1);
    overlay_thread(&state2, &mut node2);
    assert_eq!(node1["exitConfirmation"]["state"], json!("unconfirmed"));
    assert_eq!(node1["exitConfirmation"]["pids"], json!([1001]));
    assert_eq!(node2["exitConfirmation"]["state"], json!("abandoned"));
    assert_eq!(node2["exitConfirmation"]["pids"], json!([2002]));

    // `clear_for_test(&state2)` must remove the already-abandoned overlay of state2 without
    // disturbing state1.
    clear_for_test(&state2);
    let mut node2_after = json!({"id": tid});
    overlay_thread(&state2, &mut node2_after);
    assert!(node2_after.get("exitConfirmation").is_none(), "clear_for_test must remove abandoned overlays");

    let mut node1_after = json!({"id": tid});
    overlay_thread(&state1, &mut node1_after);
    assert_eq!(node1_after["exitConfirmation"]["state"], json!("unconfirmed"));
    clear_for_test(&state1);
}

#[tokio::test]
async fn abandon_all_fallback_timeout_quarantines_even_without_unconfirmed_since_ms() {
    // K5-R2 #2: when `watched` is `None` and the terminal is still in `pty`, a timeout on
    // `pty.wait` must be treated as unconfirmed (and quarantined), NOT conflated with
    // `Ok(None)` / `rec.since_ms.is_none()`.
    let (dir, state) = test_state("exit-confirm-fallback-timeout");
    let wt = dir.join("worktrees").join("s1").join("t-fallback-timeout");
    std::fs::create_dir_all(&wt).unwrap();
    let tid = format!("t-fallback-timeout-{}", util::uuid_prefix(8));
    let spec = crate::pty::PtySpec::new(&tid, "s1", "node", vec!["-e".into(), "setTimeout(() => {}, 10000)".into()], wt.clone());
    state.pty.create(spec).expect("spawn long-lived terminal");
    assert!(state.pty.has(&tid));

    let target = Target {
        path: wt.clone(),
        workspace_path: dir.to_path_buf(),
        branch_name: Some("agentoffice/t-fallback-timeout".into()),
        thread_id: Some(tid.clone()),
    };
    // Register without `watched` and without calling `mark_unconfirmed` (so `since_ms` is None).
    let _gen = register(&state, &tid, target, None);

    // Zero wait triggers `Err(Elapsed)` immediately while `state.pty.wait(&tid)` is pending.
    abandon_all_with_wait(&state, Duration::ZERO).await;

    let worktrees = crate::worktree::Worktrees::new(&state.data_dir);
    let entries = worktrees.quarantine_list().list().await;
    assert_eq!(entries.len(), 1, "timeout on pty.wait must quarantine even when since_ms is None");
    assert_eq!(entries[0].kind(), Some("shutdown"));

    let _ = state.pty.abandon_all(Duration::from_secs(2)).await;
    let _ = worktrees.quarantine_list().remove(&wt).await;
    clear_for_test(&state);
}
