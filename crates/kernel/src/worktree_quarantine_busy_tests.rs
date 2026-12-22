use std::time::Duration;

use super::tests::test_state;
use super::*;

async fn setup(name: &str) -> (crate::util::TestDir, Shared, Quarantine, Worktrees) {
    let data = crate::util::test_dir(name);
    let state = test_state(&data);
    state
        .db
        .call(|conn| {
            conn.busy_timeout(Duration::from_millis(50))?;
            Ok(())
        })
        .await
        .unwrap();
    let list = Quarantine::memory();
    list.use_database(&state);
    let trees = Worktrees::with_quarantine(&data, list.clone());
    (data, state, list, trees)
}

fn target(data: &Path, thread: &str) -> Target {
    Target {
        path: data.join("worktrees").join("sess_busy").join(thread),
        workspace_path: data.to_path_buf(),
        branch_name: Some(format!("agentoffice/{thread}")),
        thread_id: Some(thread.into()),
    }
}

fn hold_write_lock(data: &Path) -> Connection {
    let holder = Connection::open(data.join("history.db")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    holder
}

fn contains_path(entries: &[Entry], path: &Path) -> bool {
    let key = path_key(path);
    entries.iter().any(|e| path_key(Path::new(e.path())) == key)
}

#[tokio::test]
async fn a_write_that_meets_a_held_write_lock_retries_and_lands() {
    let (data, state, list, trees) = setup("wq-busy-retry-lands").await;
    let t1 = target(&data, "t1");
    let holder = hold_write_lock(&data);

    let write = trees.quarantine(&t1, Kind::Unconfirmed, "busy", &[]);
    let release = async {
        for _ in 0..500 {
            if list.db_attempts_for_test() >= 1 {
                holder.execute_batch("COMMIT").unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never attempted");
    };
    let (ok, ()) = tokio::join!(write, release);

    assert!(ok, "write should succeed after lock holder commits");
    assert!(list.db_attempts_for_test() >= 2, "expected at least 2 db attempts");
    let stored = state.db.call(|conn| read_row(conn)).await.unwrap();
    let (entries, problem) = parse_list(stored.as_deref());
    assert_eq!(problem, None);
    assert!(contains_path(&entries, &t1.path), "persisted list must contain t1");
    state.db.close();
}

#[tokio::test]
async fn a_write_lock_held_past_every_retry_fails_within_the_bound_and_stays_quarantined_here() {
    let (data, state, list, trees) = setup("wq-busy-exhausted").await;
    let t1 = target(&data, "t1");
    let t2 = target(&data, "t2");
    let holder = hold_write_lock(&data);

    let ok = trees.quarantine(&t1, Kind::Unconfirmed, "busy forever", &[]).await;
    assert!(!ok, "write must fail when write lock is held past every retry");
    assert_eq!(list.db_attempts_for_test(), BUSY_BACKOFF.len() + 1, "must attempt exactly BUSY_BACKOFF.len() + 1 times");
    assert!(trees.is_quarantined(&t1.path).await, "failed write must remain quarantined in this process");

    let row_while_locked: Option<String> =
        holder.query_row("SELECT value_json FROM app_settings WHERE key = ?", [SETTINGS_KEY], |row| row.get(0)).optional().unwrap();
    let (locked_entries, _) = parse_list(row_while_locked.as_deref());
    assert!(!contains_path(&locked_entries, &t1.path), "database must not contain t1 while write failed");

    holder.execute_batch("COMMIT").unwrap();
    drop(holder);

    assert!(trees.quarantine(&t2, Kind::Outsider, "after unlock", &[]).await, "write after unlock must succeed");
    let stored = state.db.call(|conn| read_row(conn)).await.unwrap();
    let (entries, problem) = parse_list(stored.as_deref());
    assert_eq!(problem, None);
    assert!(contains_path(&entries, &t1.path), "pending t1 must be flushed into database");
    assert!(contains_path(&entries, &t2.path), "new t2 must be persisted into database");
    assert!(lock(&list.0.pending).is_empty(), "pending list must be empty after flush");
    state.db.close();
}

#[tokio::test]
async fn other_database_errors_are_not_retried() {
    let (data, state, list, trees) = setup("wq-other-err").await;
    let t1 = target(&data, "t1");
    state.db.close();

    assert!(!trees.quarantine(&t1, Kind::Unconfirmed, "db closed", &[]).await);
    assert_eq!(list.db_attempts_for_test(), 1, "non-busy error must not be retried");
    assert!(trees.is_quarantined(&t1.path).await, "failed write must still be quarantined in pending");
}

#[tokio::test]
async fn removing_a_pending_folder_drops_it_here() {
    let (data, state, list, trees) = setup("wq-remove-pending").await;
    let t1 = target(&data, "t1");
    state.db.close();

    assert!(!trees.quarantine(&t1, Kind::Unconfirmed, "db closed", &[]).await);
    assert!(trees.is_quarantined(&t1.path).await);
    assert!(list.remove(&t1.path).await.is_err(), "remove must report db error when closed");
    assert!(!trees.is_quarantined(&t1.path).await, "remove must drop the folder from pending");
}

#[tokio::test]
async fn no_retries_while_shutting_down() {
    let (data, state, list, trees) = setup("wq-busy-shutdown").await;
    let t1 = target(&data, "t1");
    let holder = hold_write_lock(&data);
    state.orchestrator.shut_down();

    let ok = trees.quarantine(&t1, Kind::Shutdown, "shutting down", &[]).await;
    assert!(!ok, "write must fail when locked during shutdown");
    assert_eq!(list.db_attempts_for_test(), 1, "must not retry while shutting down");

    holder.execute_batch("COMMIT").unwrap();
    drop(holder);
    state.db.close();
}

#[tokio::test]
async fn a_non_busy_sqlite_error_is_not_retried() {
    let (data, state, list, trees) = setup("wq-non-busy-sqlite-err").await;
    let t1 = target(&data, "t1");

    let breaker = Connection::open(data.join("history.db")).unwrap();
    breaker.execute_batch("DROP TABLE app_settings").unwrap();
    drop(breaker);

    assert!(!trees.quarantine(&t1, Kind::Unconfirmed, "missing table", &[]).await);
    assert_eq!(list.db_attempts_for_test(), 1, "a non-busy SQLite error must not be retried");
    assert!(trees.is_quarantined(&t1.path).await, "failed write must still be quarantined in pending");
    state.db.close();
}

#[tokio::test]
async fn per_attempt_busy_timeout_is_capped_and_restored() {
    let data = crate::util::test_dir("wq-busy-timeout-cap");
    let state = test_state(&data);
    let initial_ms = state.db.call(|conn| Ok(read_busy_timeout_ms(conn)?)).await.unwrap();
    assert_eq!(initial_ms, DEFAULT_BUSY_TIMEOUT.as_millis() as u64, "default connection busy_timeout must be 5 s");

    let list = Quarantine::memory();
    list.use_database(&state);
    let per_attempt = Duration::from_millis(50);
    list.set_attempt_busy_timeout_for_test(per_attempt);
    let trees = Worktrees::with_quarantine(&data, list.clone());
    let t1 = target(&data, "t1");
    let t2 = target(&data, "t2");

    let holder = hold_write_lock(&data);
    assert!(!trees.quarantine(&t1, Kind::Unconfirmed, "bounded busy timeout", &[]).await);

    let attempts = list.db_attempts_for_test();
    assert_eq!(attempts, BUSY_BACKOFF.len() + 1, "must attempt exactly BUSY_BACKOFF.len() + 1 times");
    let max_budget_ms = (attempts as u64) * (per_attempt.as_millis() as u64);
    let total_wait_ms = list.db_busy_timeout_total_ms_for_test();
    assert!(
        total_wait_ms > 0 && total_wait_ms <= max_budget_ms,
        "db thread busy_timeout budget exceeded: total={total_wait_ms}ms, max={max_budget_ms}ms"
    );

    let after_fail_ms = state.db.call(|conn| Ok(read_busy_timeout_ms(conn)?)).await.unwrap();
    assert_eq!(after_fail_ms, initial_ms, "busy_timeout must be restored after failed quarantine write");

    holder.execute_batch("COMMIT").unwrap();
    drop(holder);

    assert!(trees.quarantine(&t2, Kind::Outsider, "after unlock", &[]).await, "write after unlock must succeed");
    let after_ok_ms = state.db.call(|conn| Ok(read_busy_timeout_ms(conn)?)).await.unwrap();
    assert_eq!(after_ok_ms, initial_ms, "busy_timeout must be restored after successful quarantine write");
    state.db.close();
}
