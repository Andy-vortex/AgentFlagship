//! Background retries of the start-up check. When `startup` could not run to the end (it returned
//! an error, for example because another process held the database's write lock), money stays
//! `Unchecked` and the kernel tries again after about 5 s, 15 s and 60 s, then every 5 minutes,
//! until one call runs to the end — sound or corrupt, either way the retries stop (a corrupt ledger
//! needs a person, not another try). A sound check opens the money routes and, in the same
//! transaction, pays the salaries that were held back; those entries reach sockets as
//! `LEDGER_APPENDED`. No other event is sent: there is no "world is open again" event, and a
//! client that met a 503 simply tries again.
//!
//! Every try runs on the database thread (`Db::call`) with a short busy wait, so a locked
//! database never holds that thread for long. The task stops before a try once the kernel is
//! shutting down, and while it sleeps it holds nothing, so it never keeps the kernel from exiting.

use std::future::Future;
use std::time::Duration;

use serde_json::json;

use super::Startup;
use crate::error::ApiResult;
use crate::logging;
use crate::server::Shared;

/// When to try again: after each of `first` in turn, then every `then_every`.
#[derive(Debug, Clone)]
pub struct Schedule {
    pub first: Vec<Duration>,
    pub then_every: Duration,
}

impl Schedule {
    /// The kernel's schedule: about 5 s, 15 s and 60 s, then every 5 minutes.
    pub fn kernel() -> Schedule {
        Schedule { first: [5, 15, 60].into_iter().map(Duration::from_secs).collect(), then_every: Duration::from_secs(300) }
    }
}

/// How the retries ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// A try ran to the end; what it found.
    Checked(Startup),
    /// The kernel began shutting down first.
    Stopped,
}

/// Tries `attempt` on `schedule` until one returns `Ok` (a check that ran to the end), or
/// `stopping` says the kernel is shutting down (looked at after every wait, before every try).
pub async fn retry<A, F, S>(schedule: &Schedule, mut attempt: A, stopping: S) -> Ended
where
    A: FnMut() -> F,
    F: Future<Output = ApiResult<Startup>>,
    S: Fn() -> bool,
{
    let mut delays = schedule.first.clone().into_iter().chain(std::iter::repeat(schedule.then_every));
    loop {
        let delay = delays.next().unwrap_or(schedule.then_every);
        tokio::time::sleep(delay).await;
        if stopping() {
            return Ended::Stopped;
        }
        if let Ok(found) = attempt().await {
            return Ended::Checked(found);
        }
    }
}

/// How long one background try waits for a lock before giving up until the next one.
const TRY_BUSY_WAIT: Duration = Duration::from_millis(200);
/// The connection's usual busy wait (`db::open_database`), restored after each try.
const USUAL_BUSY_WAIT: Duration = Duration::from_secs(5);

/// Starts the retries in the background on the kernel's schedule.
pub fn spawn(state: &Shared) {
    let state = state.clone();
    tokio::spawn(async move {
        let stopping = state.clone();
        let ended = retry(
            &Schedule::kernel(),
            || {
                let state = state.clone();
                async move {
                    state
                        .db
                        .call(|conn| {
                            conn.busy_timeout(TRY_BUSY_WAIT)?;
                            let found = super::startup(conn);
                            conn.busy_timeout(USUAL_BUSY_WAIT)?;
                            found
                        })
                        .await
                }
            },
            move || stopping.orchestrator.shutting_down(),
        )
        .await;
        if let Ended::Checked(found) = ended {
            logging::info(
                "WORLD",
                "小世界启动核对已在后台完成",
                json!({ "sound": super::money_state() == super::MoneyState::Sound, "backPaid": found.back_paid }),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use rusqlite::Connection;

    use super::*;
    use crate::world::{CORRUPT_FLAG_TEST_LOCK, MoneyState, ledger, money_state, startup};
    use crate::{repo, util};

    fn fast() -> Schedule {
        Schedule { first: vec![Duration::from_millis(1), Duration::from_millis(2)], then_every: Duration::from_millis(3) }
    }

    /// A merged run whose salary was never written, as a failed payroll leaves it.
    fn merged_unpaid(conn: &Connection) {
        let session = repo::ensure_default_session(conn, "/w", "claude").unwrap()["id"].as_str().unwrap().to_string();
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let run = serde_json::json!({
            "runId": "run_r", "sessionId": session, "revision": 2, "schemaVersion": 1, "phase": "PUBLISHED", "threadIds": [],
            "workspaceKey": "/w", "supervisorId": "claude", "originalSha": a, "candidateSha": b, "publishIntent": b,
            "policy": {"approvedVerificationChecksByWorkspace": {"/w": ["test"]}},
            "review": {"sha": b, "checks": ["test"], "passed": true, "reasons": ["ok"]},
            "tasks": [{"id": "t", "title": "改个错字", "executionSpec": "把说明里的一个错字改掉", "targetFiles": []}],
            "taskThreads": {"t": "thr_t"},
            "attempts": [{"id": "x", "taskId": "t", "threadId": "thr_t", "agentId": "codex", "exitedAt": 5, "exitCode": 0, "receipt": "PASSED", "after": b, "input": a, "dependencies": {}}],
        });
        repo::write_setting(conn, "orchestration_run:run_r", &run).unwrap();
        conn.execute(
            "INSERT INTO delivery_events (run_id, revision, session_id, phase, candidate, reason, checked_json, recorded_at) VALUES ('run_r', 2, ?, 'PUBLISHED', ?, 'MERGED', '[]', ?)",
            rusqlite::params![session, b, util::now_ms()],
        )
        .unwrap();
    }

    /// First try: another connection holds the write lock, the check cannot run. The lock is let go;
    /// the next try (after the injected delay, no real 5 s) runs to the end, opens money and pays
    /// the salary that was held back.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the other corrupt-flag users out
    async fn a_check_that_could_not_run_is_tried_again_until_it_runs() {
        let _flag = CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = util::test_dir("world-recheck");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        merged_unpaid(&conn);
        conn.busy_timeout(Duration::from_millis(20)).unwrap();
        let holder = crate::db::open_database(&dir).unwrap().conn;
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(startup(&mut conn).is_err(), "the first check cannot run");
        assert_eq!(money_state(), MoneyState::Unchecked);

        let tries = Cell::new(0);
        let holder = std::cell::RefCell::new(Some(holder));
        let conn = std::cell::RefCell::new(conn);
        let ended = retry(
            &fast(),
            || {
                tries.set(tries.get() + 1);
                let found = startup(&mut conn.borrow_mut());
                if found.is_err() {
                    // Still locked on the first retry; the lock goes away afterwards.
                    holder.borrow_mut().take().unwrap().execute_batch("ROLLBACK").unwrap();
                }
                std::future::ready(found)
            },
            || false,
        )
        .await;
        assert_eq!(tries.get(), 2, "one more failed try, then one that ran");
        let Ended::Checked(found) = ended else { panic!("not checked: {ended:?}") };
        assert_eq!(found.back_paid, 1, "the held-back salary is paid by the check that ran");
        assert_eq!(money_state(), MoneyState::Sound);
        assert_eq!(ledger::balances(&conn.borrow()).unwrap()["members"]["codex"], 90);
    }

    /// A check that runs to the end and finds the ledger corrupt is final: no more tries.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // a single-threaded test runtime; the lock only keeps the other corrupt-flag users out
    async fn a_check_that_finds_the_ledger_corrupt_is_not_tried_again() {
        let _flag = CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut conn = util::test_conn("world-recheck-corrupt");
        conn.execute_batch(
            "DROP TRIGGER world_ledger_post;
             INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:x', 'purchase', NULL, 500, 0, -500, 'i', '{}', 1);",
        )
        .unwrap();
        let tries = Cell::new(0);
        let ended = retry(
            &fast(),
            || {
                tries.set(tries.get() + 1);
                std::future::ready(startup(&mut conn))
            },
            || false,
        )
        .await;
        assert_eq!(tries.get(), 1);
        assert!(matches!(ended, Ended::Checked(Startup { balances: ledger::Reconciled::Corrupt { .. }, .. })), "{ended:?}");
        assert_eq!(money_state(), MoneyState::Corrupt);
        let mut fresh = util::test_conn("world-recheck-corrupt-after");
        startup(&mut fresh).unwrap();
    }

    /// Once the kernel is shutting down the task ends without another try.
    #[tokio::test]
    async fn the_retries_end_when_the_kernel_shuts_down() {
        let tries = Cell::new(0);
        let stopping = Cell::new(false);
        let ended = retry(
            &fast(),
            || {
                tries.set(tries.get() + 1);
                // The first try fails and the kernel then begins to shut down.
                stopping.set(true);
                std::future::ready(Err(crate::error::ApiError::unavailable()))
            },
            || stopping.get(),
        )
        .await;
        assert_eq!((ended, tries.get()), (Ended::Stopped, 1));
    }
}
