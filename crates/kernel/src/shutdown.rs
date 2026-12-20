//! Bounded shutdown budget for the kernel (HTTP and `--mcp-stdio` modes).
//!
//! External launchers and the conformance harness wait up to 10 s after `SIGTERM` before sending
//! `SIGKILL`. Every waiting step in shutdown keeps its own per-step cap (preserving normal-case
//! behaviour), but is also bounded by the remaining total budget ([`TOTAL_SHUTDOWN_BUDGET`] = 8 s),
//! while reserving a mandatory tail so earlier waits can never starve:
//! - `exit_confirm::abandon_all` (last forced kill, quarantine persistence, marking records finished),
//! - `usage::flush_on_exit`,
//! - `db.close()`, and
//! - `containment::finish` non-blocking cleanup (`sweep_adopted`, control-socket cleanup).

use std::future::Future;
use std::time::Duration;

use serde_json::json;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::server::Shared;
use crate::{containment, logging, orchestrator, process};

/// Total wall-clock budget from shutdown entry to process exit (leaves 2 s margin under 10 s).
pub const TOTAL_SHUTDOWN_BUDGET: Duration = Duration::from_secs(8);

/// Tail reserved for `abandon_all`, `usage::flush_on_exit`, `db.close()`, and `containment::finish`
/// so pre-abandon waits (`control::shut_down`, `children`/`http`, `control::settle`) share at most
/// `TOTAL_SHUTDOWN_BUDGET - MANDATORY_TAIL_RESERVE` (6 s).
pub const MANDATORY_TAIL_RESERVE: Duration = Duration::from_secs(2);

/// Reserved after `abandon_all`'s wait for quarantine DB writes, `usage::flush_on_exit`,
/// `db.close()`, and `containment::finish`.
pub const POST_ABANDON_RESERVE: Duration = Duration::from_secs(1);

/// Reserved at the very end for `containment::finish`'s non-blocking cleanup (`sweep_adopted` and
/// control-socket removal).
pub const FINISH_CLEANUP_RESERVE: Duration = Duration::from_millis(250);

/// Per-step cap for `control::shut_down` waiting on worker lifecycles.
pub const SHUTDOWN_LIFECYCLE_WAIT: Duration = Duration::from_secs(2);

/// Per-step cap for stopping all child process groups and terminals (grace 1.5 s + forced kill).
pub const CHILD_STOP_DEADLINE: Duration = Duration::from_secs(3);

/// Per-step cap for graceful HTTP server shutdown.
pub const HTTP_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(3);

/// Per-step cap for `control::settle` waiting on workers to record `exitedAt`.
pub const SETTLE_WAIT: Duration = Duration::from_secs(2);

/// Per-step cap for `exit_confirm::abandon_all` waiting on workers that were NOT already
/// `Unconfirmed` before shutdown started.
pub const ABANDON_WAIT: Duration = Duration::from_secs(2);

/// Short cap for workers/terminals already known to be `Unconfirmed` or `Abandoned` when shutdown
/// begins (their trees were already repeatedly killed without draining).
pub const ABANDON_UNCONFIRMED_WAIT: Duration = Duration::from_millis(250);

/// Per-step cap for `containment::finish` waiting for remaining non-unconfirmed terminals to
/// release (matches the pre-budget 3 s limit for normal killable terminals; still bounded by
/// `budget.for_finish(...)` so worst-case never exceeds [`TOTAL_SHUTDOWN_BUDGET`]).
pub const FINISH_ABANDON_WAIT: Duration = Duration::from_secs(3);

/// Per-step cap for draining the MCP stdio stdout writer on shutdown.
pub const MCP_WRITER_DRAIN_DEADLINE: Duration = Duration::from_secs(2);

/// Value-type shutdown deadline passed explicitly through shutdown steps (no global mutable state).
#[derive(Clone, Copy, Debug)]
pub struct ShutdownBudget {
    #[cfg(test)]
    started: tokio::time::Instant,
    deadline: tokio::time::Instant,
    mandatory_tail_reserve: Duration,
    post_abandon_reserve: Duration,
    finish_cleanup_reserve: Duration,
}

fn scale_reserve(reserve: Duration, total: Duration) -> Duration {
    let base = TOTAL_SHUTDOWN_BUDGET.as_nanos();
    let scaled = reserve.as_nanos().saturating_mul(total.as_nanos()) / base;
    Duration::from_nanos(scaled.min(u64::MAX as u128) as u64)
}

impl ShutdownBudget {
    /// Starts a new budget with [`TOTAL_SHUTDOWN_BUDGET`].
    pub fn start() -> Self {
        Self::with_total(TOTAL_SHUTDOWN_BUDGET)
    }

    /// Starts a new budget with a custom total duration, scaling the tail reserves proportionally
    /// to `total / TOTAL_SHUTDOWN_BUDGET`.
    pub fn with_total(total: Duration) -> Self {
        let now = tokio::time::Instant::now();
        Self {
            #[cfg(test)]
            started: now,
            deadline: now + total,
            mandatory_tail_reserve: scale_reserve(MANDATORY_TAIL_RESERVE, total),
            post_abandon_reserve: scale_reserve(POST_ABANDON_RESERVE, total),
            finish_cleanup_reserve: scale_reserve(FINISH_CLEANUP_RESERVE, total),
        }
    }

    /// Remaining time before the overall shutdown deadline.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(tokio::time::Instant::now())
    }

    #[cfg(test)]
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Wait allowance for pre-abandon steps (`control::shut_down`, `children`/`http`,
    /// `control::settle`, MCP stdout writer). Never eats into the mandatory tail reserve.
    pub fn for_wait(&self, step_cap: Duration) -> Duration {
        Self::allow(self.remaining(), self.mandatory_tail_reserve, step_cap)
    }

    /// Wait allowance for `exit_confirm::abandon_all`. Never eats into the post-abandon reserve.
    pub fn for_abandon(&self, step_cap: Duration) -> Duration {
        Self::allow(self.remaining(), self.post_abandon_reserve, step_cap)
    }

    /// Wait allowance for `containment::finish`'s terminal-release wait. Never eats into the
    /// finish cleanup reserve.
    pub fn for_finish(&self, step_cap: Duration) -> Duration {
        Self::allow(self.remaining(), self.finish_cleanup_reserve, step_cap)
    }

    fn allow(remaining: Duration, reserve: Duration, step_cap: Duration) -> Duration {
        remaining.saturating_sub(reserve).min(step_cap)
    }
}

/// Executes the HTTP kernel shutdown sequence under [`TOTAL_SHUTDOWN_BUDGET`].
pub async fn run_http_shutdown(state: &Shared, shutdown_sender: oneshot::Sender<()>, serve: JoinHandle<std::io::Result<()>>) {
    let budget = ShutdownBudget::start();
    run_http_shutdown_with(
        state,
        budget,
        move || {
            let _ = shutdown_sender.send(());
        },
        |stop_limit| async move {
            let (terminals, processes) = tokio::join!(state.pty.stop_all(stop_limit), process::Registry::global().stop_all(stop_limit));
            if terminals + processes > 0 {
                logging::info("KERNEL", "已停止子进程", json!({ "terminals": terminals, "processes": processes }));
            }
        },
        |http_limit| async move {
            // Idle keep-alive connections end with the graceful shutdown; a stuck one cannot hold the exit.
            if tokio::time::timeout(http_limit, serve).await.is_err() {
                logging::warn("KERNEL", "部分连接未及时关闭", json!({}));
            }
        },
        |finish_budget| async move {
            // Adopted orphans that carry one of our tokens are killed last.
            containment::finish_with_budget(state, finish_budget).await;
        },
    )
    .await;
}

/// Core shutdown orchestration shared by [`run_http_shutdown`] and deterministic unit tests.
pub(crate) async fn run_http_shutdown_with<StopChildren, StopChildrenFut, CloseHttp, CloseHttpFut, Finish, FinishFut>(
    state: &Shared,
    budget: ShutdownBudget,
    signal_http_shutdown: impl FnOnce(),
    stop_children: StopChildren,
    close_http: CloseHttp,
    finish_containment: Finish,
) where
    StopChildren: FnOnce(Duration) -> StopChildrenFut,
    StopChildrenFut: Future<Output = ()>,
    CloseHttp: FnOnce(Duration) -> CloseHttpFut,
    CloseHttpFut: Future<Output = ()>,
    Finish: FnOnce(ShutdownBudget) -> FinishFut,
    FinishFut: Future<Output = ()>,
{
    state.orchestrator.shut_down();
    state.code_index.cancel();
    let lifecycles = orchestrator::control::shut_down_with_budget(state, budget).await;
    state.hub.close_all();
    signal_http_shutdown();
    // Every child process group and terminal is stopped (polite signal, grace, forced kill)
    // while the HTTP server closes; neither may hold the exit past its deadline.
    let children = stop_children(budget.for_wait(CHILD_STOP_DEADLINE));
    let http = close_http(budget.for_wait(HTTP_SHUTDOWN_DEADLINE));
    tokio::join!(children, http);
    // A worker whose process exited during the stop above records that exit before the database closes.
    orchestrator::control::settle_with_budget(state, lifecycles, budget).await;
    // Workers whose exit is still unconfirmed get a last kill; survivors are quarantined.
    orchestrator::exit_confirm::abandon_all_with_budget(state, budget).await;
    // Usage the meter has not written yet is written before the database closes.
    orchestrator::usage::flush_on_exit(state).await;
    let closing = state.clone();
    let _ = tokio::task::spawn_blocking(move || closing.db.close()).await;
    finish_containment(budget).await;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use serde_json::json;
    use tokio::sync::watch;

    use super::*;
    use crate::orchestrator::exit_confirm;
    use crate::pty::{EXIT_UNCONFIRMED, PtyExit};
    use crate::worktree_quarantine::{self, Target};

    fn make_state(tag: &str) -> (crate::util::TestDir, Shared) {
        let dir = crate::util::test_dir(tag);
        let db = crate::db::Db::start(crate::db::open_database(&dir).unwrap().conn);
        let hub = Arc::new(crate::server::Hub::default());
        let state = Arc::new(crate::server::AppState {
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
        worktree_quarantine::bind_database(&state);
        (dir, state)
    }

    /// Pure arithmetic verification of all `for_*` budget slices across every combination of
    /// earlier step durations: sum of waits never exceeds [`TOTAL_SHUTDOWN_BUDGET`] and every
    /// mandatory tail reserve is preserved; normal fast runs retain full per-step caps.
    #[test]
    fn budget_arithmetic_never_exceeds_total_and_always_preserves_tail() {
        let total = TOTAL_SHUTDOWN_BUDGET;
        let step_ms = [0u64, 250, 500, 1000, 1500, 2000, 3000, 4000, 6000, 7000, 8000];
        for &s1_want in &step_ms {
            let mut used = Duration::ZERO;
            let a1 = ShutdownBudget::allow(total.saturating_sub(used), MANDATORY_TAIL_RESERVE, SHUTDOWN_LIFECYCLE_WAIT);
            let s1 = Duration::from_millis(s1_want).min(a1);
            used += s1;
            assert!(total.saturating_sub(used) >= MANDATORY_TAIL_RESERVE, "after shut_down: used={used:?}");

            for &s2_want in &step_ms {
                let a2 = ShutdownBudget::allow(total.saturating_sub(used), MANDATORY_TAIL_RESERVE, CHILD_STOP_DEADLINE);
                let s2 = Duration::from_millis(s2_want).min(a2);
                let used2 = used + s2;
                assert!(total.saturating_sub(used2) >= MANDATORY_TAIL_RESERVE, "after children/http: used={used2:?}");

                for &s3_want in &step_ms {
                    let a3 = ShutdownBudget::allow(total.saturating_sub(used2), MANDATORY_TAIL_RESERVE, SETTLE_WAIT);
                    let s3 = Duration::from_millis(s3_want).min(a3);
                    let used3 = used2 + s3;
                    assert!(total.saturating_sub(used3) >= MANDATORY_TAIL_RESERVE, "after settle: used={used3:?}");

                    for &s4_want in &step_ms {
                        let a4 = ShutdownBudget::allow(total.saturating_sub(used3), POST_ABANDON_RESERVE, ABANDON_WAIT);
                        let s4 = Duration::from_millis(s4_want).min(a4);
                        let used4 = used3 + s4;
                        assert!(total.saturating_sub(used4) >= POST_ABANDON_RESERVE, "after abandon: used={used4:?}");

                        let a5 = ShutdownBudget::allow(total.saturating_sub(used4), FINISH_CLEANUP_RESERVE, FINISH_ABANDON_WAIT);
                        let used5 = used4 + a5;
                        assert!(total.saturating_sub(used5) >= FINISH_CLEANUP_RESERVE, "after finish: used={used5:?}");
                        assert!(used5 <= total - FINISH_CLEANUP_RESERVE, "total waits {used5:?} exceeded cap");
                    }
                }
            }
        }
        // Normal case: fast earlier steps retain full per-step caps.
        assert_eq!(ShutdownBudget::allow(total, MANDATORY_TAIL_RESERVE, SHUTDOWN_LIFECYCLE_WAIT), SHUTDOWN_LIFECYCLE_WAIT);
        assert_eq!(ShutdownBudget::allow(total - Duration::from_secs(2), MANDATORY_TAIL_RESERVE, CHILD_STOP_DEADLINE), CHILD_STOP_DEADLINE);
        assert_eq!(ShutdownBudget::allow(total - Duration::from_secs(4), MANDATORY_TAIL_RESERVE, SETTLE_WAIT), SETTLE_WAIT);
        assert_eq!(ShutdownBudget::allow(total - Duration::from_secs(5), POST_ABANDON_RESERVE, ABANDON_WAIT), ABANDON_WAIT);
        assert_eq!(ShutdownBudget::allow(total - Duration::from_secs(4), FINISH_CLEANUP_RESERVE, FINISH_ABANDON_WAIT), FINISH_ABANDON_WAIT);
    }

    /// Worst-case test with a scaled budget (`ShutdownBudget::with_total(800 ms)`): a
    /// still-running worker whose descendant never exits, a hung HTTP connection, and an
    /// unresponsive containment shim. Must finish proportionally within the scaled budget (with
    /// generous scheduling/SQLite margin), trigger the last kill, quarantine the worktree with
    /// `kind = "shutdown"`, mark records finished, and execute `db.close()`.
    #[tokio::test]
    async fn worst_case_unkillable_descendant_and_unresponsive_shim_finishes_within_budget() {
        let (dir, state) = make_state("shutdown-worst-case");
        let wt = dir.join("worktrees").join("s1").join("t-worst");
        std::fs::create_dir_all(&wt).unwrap();
        let tid = "t-worst";
        let target = Target {
            path: wt.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-worst".into()),
            thread_id: Some(tid.into()),
        };

        let (_done_tx, done_rx) = watch::channel::<Option<Arc<PtyExit>>>(None);
        let last_kill_sent = Arc::new(AtomicBool::new(false));
        let generation = exit_confirm::register_pending_for_test(&state, tid, target, done_rx, last_kill_sent.clone());
        // Track a worker lifecycle that never finishes on its own (blocked on the unkillable tree).
        state.orchestrator.registry().track_thread(tid.into(), tokio::spawn(std::future::pending::<()>()));

        let finish_cleanup_ran = Arc::new(AtomicBool::new(false));
        let finish_flag = finish_cleanup_ran.clone();
        let scaled_total = Duration::from_millis(800);
        let budget = ShutdownBudget::with_total(scaled_total);

        run_http_shutdown_with(
            &state,
            budget,
            || {},
            |stop_limit| async move {
                // Child tree never exits: consumes the full `stop_limit`.
                tokio::time::sleep(stop_limit).await;
            },
            |http_limit| async move {
                // Stuck HTTP keep-alive connection: consumes the full `http_limit`.
                tokio::time::sleep(http_limit).await;
            },
            |finish_budget| async move {
                // Unresponsive shim: consumes the full `for_finish` wait, then mandatory cleanup runs.
                let wait = finish_budget.for_finish(FINISH_ABANDON_WAIT);
                tokio::time::sleep(wait).await;
                finish_flag.store(true, Ordering::SeqCst);
            },
        )
        .await;

        let elapsed = budget.elapsed();
        assert!(
            elapsed >= Duration::from_millis(650),
            "scaled worst-case must still exercise all bounded waits (~775 ms), took {elapsed:?}"
        );
        assert!(
            elapsed <= scaled_total + Duration::from_millis(1200),
            "worst-case shutdown must stay within {scaled_total:?} (+1200 ms margin), took {elapsed:?}"
        );
        assert!(last_kill_sent.load(Ordering::SeqCst), "abandon_all must still trigger the last forced kill");
        assert!(finish_cleanup_ran.load(Ordering::SeqCst), "containment::finish mandatory cleanup must run");
        assert!(exit_confirm::is_shutdown_abandoned(&state), "records must be marked shutdown-abandoned");
        assert!(
            exit_confirm::mark_unconfirmed(&state, tid, generation, 2000, EXIT_UNCONFIRMED, &[777], None).is_none(),
            "late unconfirmed updates must be ignored after shutdown"
        );
        // `db.close()` must have executed: subsequent DB calls fail.
        assert!(state.db.call(|_| Ok(())).await.is_err(), "db.close() must have closed the database");

        // Reopen SQLite from disk and verify the quarantine list entry was persisted before close.
        let conn = crate::db::open_database(&dir).unwrap().conn;
        let stored: String = conn
            .query_row("SELECT value_json FROM app_settings WHERE key = ?", [worktree_quarantine::SETTINGS_KEY], |r| r.get(0))
            .expect("quarantine entry must be persisted to SQLite before db.close()");
        let entries: serde_json::Value = serde_json::from_str(&stored).unwrap();
        let arr = entries.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["kind"], json!("shutdown"));
        assert_eq!(arr[0]["path"], json!(worktree_quarantine::resolve(&wt).to_string_lossy()));

        exit_confirm::clear_for_test(&state);
    }

    /// D1 scenario (real clock): worker is ALREADY `Unconfirmed` when shutdown starts.
    /// Earlier steps must NOT wait full 2 s + 3 s + 2 s for it; `abandon_all` triggers the last
    /// kill and waits only `ABANDON_UNCONFIRMED_WAIT` (250 ms), persists quarantine (`kind = "shutdown"`),
    /// marks finished, closes DB, and finishes well under 2 s.
    #[tokio::test]
    async fn already_unconfirmed_worker_does_not_wait_full_step_caps() {
        let (dir, state) = make_state("shutdown-already-unconfirmed");
        let wt = dir.join("worktrees").join("s1").join("t-d1");
        std::fs::create_dir_all(&wt).unwrap();
        let tid = "t-d1";
        let target = Target {
            path: wt.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-d1".into()),
            thread_id: Some(tid.into()),
        };

        let (_done_tx, done_rx) = watch::channel::<Option<Arc<PtyExit>>>(None);
        let last_kill_sent = Arc::new(AtomicBool::new(false));
        let generation = exit_confirm::register_pending_for_test(&state, tid, target, done_rx, last_kill_sent.clone());
        assert!(exit_confirm::mark_unconfirmed(&state, tid, generation, 1000, EXIT_UNCONFIRMED, &[33373], None).is_some());
        state.orchestrator.registry().track_thread(tid.into(), tokio::spawn(std::future::pending::<()>()));

        let budget = ShutdownBudget::start();
        run_http_shutdown_with(
            &state,
            budget,
            || {},
            |_stop_limit| async move {
                // `pty.stop_all` skips waiting on already-Unconfirmed terminals.
            },
            |_http_limit| async move {},
            |finish_budget| async move {
                // Unresponsive shim for an already-Unconfirmed terminal gets only `ABANDON_UNCONFIRMED_WAIT`.
                tokio::time::sleep(finish_budget.for_finish(ABANDON_UNCONFIRMED_WAIT)).await;
            },
        )
        .await;

        let elapsed = budget.elapsed();
        assert!(
            elapsed <= Duration::from_secs(2),
            "already-unconfirmed shutdown should finish quickly (~0.5 s + margin), took {elapsed:?}"
        );
        assert!(last_kill_sent.load(Ordering::SeqCst), "abandon_all must still trigger the last forced kill");
        assert!(exit_confirm::is_shutdown_abandoned(&state));
        assert!(state.db.call(|_| Ok(())).await.is_err(), "db.close() must have executed");

        let conn = crate::db::open_database(&dir).unwrap().conn;
        let stored: String = conn
            .query_row("SELECT value_json FROM app_settings WHERE key = ?", [worktree_quarantine::SETTINGS_KEY], |r| r.get(0))
            .expect("quarantine entry must be persisted");
        let entries: serde_json::Value = serde_json::from_str(&stored).unwrap();
        let arr = entries.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["kind"], json!("shutdown"));
        assert_eq!(arr[0]["pids"], json!([33373]));

        exit_confirm::clear_for_test(&state);
    }

    /// Normal case (real clock): descendant exits within 1 s. Shutdown waits for confirmation,
    /// does NOT abandon early, does NOT write the quarantine list, and closes the database.
    #[tokio::test]
    async fn normal_descendant_exiting_within_1s_confirms_without_quarantine() {
        let (dir, state) = make_state("shutdown-normal-1s");
        let wt = dir.join("worktrees").join("s1").join("t-ok");
        std::fs::create_dir_all(&wt).unwrap();
        let tid = "t-ok";
        let target = Target {
            path: wt.clone(),
            workspace_path: dir.to_path_buf(),
            branch_name: Some("agentoffice/t-ok".into()),
            thread_id: Some(tid.into()),
        };

        let (done_tx, done_rx) = watch::channel::<Option<Arc<PtyExit>>>(None);
        let last_kill_sent = Arc::new(AtomicBool::new(false));
        let generation = exit_confirm::register_pending_for_test(&state, tid, target, done_rx, last_kill_sent.clone());

        let state_for_worker = state.clone();
        let lifecycle = tokio::spawn(async move {
            // Simulate a worker whose descendant exits cleanly after 800 ms.
            tokio::time::sleep(Duration::from_millis(800)).await;
            let _ = done_tx.send(Some(Arc::new(PtyExit { code: Some(0), stopped: true, abandoned: false, ..Default::default() })));
            exit_confirm::mark_confirmed(&state_for_worker, tid, generation);
        });
        state.orchestrator.registry().track_thread(tid.into(), lifecycle);

        let budget = ShutdownBudget::start();
        run_http_shutdown_with(
            &state,
            budget,
            || {},
            |_stop_limit| async move {},
            |_http_limit| async move {},
            |_finish_budget| async move {},
        )
        .await;

        let elapsed = budget.elapsed();
        assert!(elapsed >= Duration::from_millis(750), "must wait for the normal exit confirmation, took {elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "must return promptly once confirmed, took {elapsed:?}");
        assert!(!last_kill_sent.load(Ordering::SeqCst), "confirmed worker must not be abandoned");
        assert!(state.db.call(|_| Ok(())).await.is_err(), "db.close() must have executed");

        // Reopen SQLite: no quarantine entry should exist.
        let conn = crate::db::open_database(&dir).unwrap().conn;
        let stored: rusqlite::Result<String> =
            conn.query_row("SELECT value_json FROM app_settings WHERE key = ?", [worktree_quarantine::SETTINGS_KEY], |r| r.get(0));
        assert!(stored.is_err(), "confirmed normal exit must not write any quarantine entry");

        exit_confirm::clear_for_test(&state);
    }

    // TS: http-shutdown.test.ts — closeHttpServer lets a request being answered finish within the grace
    #[tokio::test]
    async fn http_shutdown_lets_in_flight_request_finish_within_grace() {
        let (_dir, state) = make_state("shutdown-http-inflight");
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_tx = Arc::new(std::sync::Mutex::new(Some(entered_tx)));
        let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));

        let app = axum::Router::new().route(
            "/slow",
            axum::routing::get(move || {
                let entered_tx = entered_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    if let Some(tx) = entered_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_rx.lock().await.take() {
                        let _ = rx.await;
                    }
                    "finished"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let serve = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let reply = tokio::spawn(async move { client.get(format!("http://{addr}/slow")).send().await.unwrap().text().await.unwrap() });
        tokio::time::timeout(Duration::from_secs(5), entered_rx).await.expect("handler must be reached").unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = release_tx.send(());
        });

        // Scaled budget (1200 ms total -> ~900 ms http_limit) so the product's `http_limit` is
        // exercised directly without hardcoding a timeout in the test closure.
        let budget = ShutdownBudget::with_total(Duration::from_millis(1200));
        let received_limit = Arc::new(std::sync::Mutex::new(None::<Duration>));
        let received_limit_c = received_limit.clone();
        let http_timed_out = Arc::new(AtomicBool::new(false));
        let http_timed_out_c = http_timed_out.clone();
        run_http_shutdown_with(
            &state,
            budget,
            move || {
                let _ = shutdown_tx.send(());
            },
            |_stop_limit| async move {},
            |http_limit| async move {
                *received_limit_c.lock().unwrap() = Some(http_limit);
                // Matches `run_http_shutdown`'s `close_http` closure verbatim.
                if tokio::time::timeout(http_limit, serve).await.is_err() {
                    http_timed_out_c.store(true, Ordering::SeqCst);
                }
            },
            |_finish_budget| async move {},
        )
        .await;

        let http_limit = received_limit.lock().unwrap().expect("close_http must receive http_limit");
        assert!(http_limit <= HTTP_SHUTDOWN_DEADLINE, "http_limit {http_limit:?} exceeded cap");
        assert!(!http_timed_out.load(Ordering::SeqCst), "graceful HTTP shutdown must complete within http_limit ({http_limit:?})");

        let body = tokio::time::timeout(Duration::from_secs(5), reply).await.unwrap().unwrap();
        assert_eq!(body, "finished", "in-flight answer must not be cut off");
        exit_confirm::clear_for_test(&state);
    }

    // TS: http-shutdown.test.ts — closeHttpServer ends a request that is still unanswered when the grace is over
    #[tokio::test]
    async fn http_shutdown_cuts_unanswered_request_when_grace_expires() {
        let (_dir, state) = make_state("shutdown-http-cut");
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_tx = Arc::new(std::sync::Mutex::new(Some(entered_tx)));

        // Run the HTTP server on its own thread + runtime so tearing it down after the grace
        // expires cancels detached per-connection tasks just as process exit does.
        let (init_tx, init_rx) = tokio::sync::oneshot::channel();
        let (rt_stop_tx, rt_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let rt_thread = std::thread::spawn(move || {
            let server_rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            server_rt.block_on(async {
                let app = axum::Router::new().route(
                    "/hang",
                    axum::routing::get(move || {
                        let entered_tx = entered_tx.clone();
                        async move {
                            if let Some(tx) = entered_tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            std::future::pending::<&'static str>().await
                        }
                    }),
                );
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let addr = listener.local_addr().unwrap();
                let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
                let serve = tokio::spawn(async move {
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async {
                            let _ = shutdown_rx.await;
                        })
                        .await
                });
                let _ = init_tx.send((addr, shutdown_tx, serve));
                let _ = rt_stop_rx.await;
            });
            server_rt.shutdown_timeout(Duration::from_millis(50));
        });
        let (addr, shutdown_tx, serve) = init_rx.await.unwrap();

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let reply = tokio::spawn(async move { client.get(format!("http://{addr}/hang")).send().await });
        tokio::time::timeout(Duration::from_secs(5), entered_rx).await.expect("handler must be reached").unwrap();

        // Scaled budget (600 ms total -> ~450 ms http_limit) so the product's computed `http_limit`
        // governs the timeout rather than a hardcoded duration.
        let budget = ShutdownBudget::with_total(Duration::from_millis(600));
        let expected_limit = budget.for_wait(HTTP_SHUTDOWN_DEADLINE);
        let received_limit = Arc::new(std::sync::Mutex::new(None::<Duration>));
        let received_limit_c = received_limit.clone();
        let http_timed_out = Arc::new(AtomicBool::new(false));
        let http_timed_out_c = http_timed_out.clone();
        let started = std::time::Instant::now();
        run_http_shutdown_with(
            &state,
            budget,
            move || {
                let _ = shutdown_tx.send(());
            },
            |_stop_limit| async move {},
            |http_limit| async move {
                *received_limit_c.lock().unwrap() = Some(http_limit);
                // Matches `run_http_shutdown`'s `close_http` closure verbatim.
                if tokio::time::timeout(http_limit, serve).await.is_err() {
                    http_timed_out_c.store(true, Ordering::SeqCst);
                }
            },
            |_finish_budget| async move {},
        )
        .await;
        let took = started.elapsed();

        let http_limit = received_limit.lock().unwrap().expect("close_http must receive http_limit");
        assert!(http_timed_out.load(Ordering::SeqCst), "unanswered request must hit the HTTP grace deadline");
        assert!(http_limit <= HTTP_SHUTDOWN_DEADLINE, "http_limit {http_limit:?} exceeded HTTP_SHUTDOWN_DEADLINE");
        assert!(
            http_limit >= expected_limit.saturating_sub(Duration::from_millis(150)),
            "close_http received unexpectedly tiny http_limit {http_limit:?} (expected ~{expected_limit:?})"
        );
        assert!(
            took >= http_limit.saturating_sub(Duration::from_millis(50)) && took < Duration::from_secs(2),
            "unexpected shutdown duration: took={took:?}, http_limit={http_limit:?}"
        );

        let _ = rt_stop_tx.send(());
        let _ = tokio::task::spawn_blocking(move || rt_thread.join()).await;

        let client_res =
            tokio::time::timeout(Duration::from_secs(5), reply).await.expect("client must unblock after server teardown").unwrap();
        assert!(client_res.is_err(), "unanswered client connection must be cut off");
        exit_confirm::clear_for_test(&state);
    }
}
