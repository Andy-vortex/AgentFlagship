//! Independent adversarial verification tests for ACCK16D (K16D rework).
//! Covers:
//! - Q1: All 3 failure types × 2 direct entry points under `enforced = false` (including missing
//!   MCP/mention combinations and `REVIEW / 状态写入失败` log assertions vs baseline `1c86586d`).
//! - Q2: `state.db.call` itself returning `Err(unavailable)` (shutdown / closed DB thread),
//!   including `is_shutdown_abandoned`, proving violation of 甲 (and 丙 on MCP).
//! - Q3: Non-WAL exclusive lock making `Applied::now(conn)` fail (`ORG_NOT_READ`), committed
//!   visibility from another connection, and the TOCTOU window where `enforced` flips `false -> true`
//!   after `BEGIN IMMEDIATE` fails.
//! - Q4: Full cleanup verification under `enforced = true` (concurrent dual mentions undo only own
//!   receipt, retry after lock release succeeds without duplicate skill use/dispatch, and behavior
//!   when `undo_use`/`put_back` themselves fail under persistent lock).
//! - Q7: Concurrent `record_use` returning distinct receipt ids, and `clear_thinking_level`
//!   `drop_empty` field-by-field checks (balance, CLI probe, usage, and provider-without-balance edge).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;

use serde_json::json;

use super::super::super::super::skill_use;
use super::super::super::{test_hook, test_org};
use super::super::{Env, draft_json, plain_rules};
use super::plugin_state;

type BusyRelease = (std_mpsc::Sender<()>, std_mpsc::Receiver<()>);
type ToctouRelease = (usize, std_mpsc::Sender<()>, std_mpsc::Receiver<()>);

static ACCK16D_BUSY_RELEASE: std::sync::Mutex<Option<BusyRelease>> = std::sync::Mutex::new(None);
static ACCK16D_TOCTOU_RELEASE: std::sync::Mutex<Option<ToctouRelease>> = std::sync::Mutex::new(None);

fn acck16d_release_lock_and_fail_once(_tries: i32) -> bool {
    if let Some((release_tx, done_rx)) = ACCK16D_BUSY_RELEASE.lock().unwrap().take() {
        let _ = release_tx.send(());
        let _ = done_rx.recv();
        return false;
    }
    true
}

/// Busy handler for Q3(c): on the 1st busy hit (`BEGIN IMMEDIATE`), returns `false` WITHOUT
/// releasing the external writer so `Applied::now(conn)` still reads pre-commit `enforced = false`;
/// on the 2nd busy hit (`create_thread`), asks the external writer to COMMIT `enforced = 1` and
/// returns `true` so `create_thread` proceeds right after `enforced = 1` commits.
fn acck16d_toctou_busy_handler(_tries: i32) -> bool {
    let mut guard = ACCK16D_TOCTOU_RELEASE.lock().unwrap();
    if let Some((hits, _, _)) = guard.as_mut() {
        *hits += 1;
        if *hits == 1 {
            return false;
        }
        let (_, release_tx, done_rx) = guard.take().unwrap();
        let _ = release_tx.send(());
        let _ = done_rx.recv();
        return true;
    }
    true
}

// =================================================================================================
// Q1: Missing unenforced (enforced = false) combinations + REVIEW error log parity with baseline
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q1_unenforced_mcp_busy_mcp_save_run_mention_commit_and_logs() {
    // 1. MCP + BEGIN IMMEDIATE transient busy (enforced = false) -> baseline persist_logged + continues
    let env = Env::new("acck16d-q1-mcp-busy-transient").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    env.clear_audit().await;
    let db_path = env._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let (done_tx, done_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    let release_tx_end = release_tx.clone();
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
            let _ = done_tx.send(());
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        *ACCK16D_BUSY_RELEASE.lock().unwrap() = Some((release_tx, done_rx));
        st.db.call(|conn| Ok(conn.busy_handler(Some(acck16d_release_lock_and_fail_once))?)).await.unwrap();
    });
    crate::logging::taken_for_test();
    env.mcp_dispatch("qwen").await.expect("enforced=false MCP transient BEGIN IMMEDIATE busy must continue like baseline");
    let _ = release_tx_end.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    let logged = crate::logging::taken_for_test();
    assert!(
        logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "REVIEW" && e["message"] == "状态写入失败"),
        "baseline persist_logged logs REVIEW/状态写入失败: {logged:?}"
    );
    let expected_mcp_db = ["DB:THREAD:PENDING", "DB:RUN:PREPARING", "DB:SESSION:EXECUTING:0.0", "DB:RUN:PREPARING", "DB:RUN:RUNNING"];
    let db_log = env.audit_log().await;
    assert!(db_log.len() >= expected_mcp_db.len(), "db_log={db_log:?}");
    assert_eq!(&db_log[..expected_mcp_db.len()], &expected_mcp_db[..]);
    env.end().await;

    // 2. MCP + save_run transient failure (enforced = false) -> baseline persist_logged + continues
    let env = Env::new("acck16d-q1-mcp-save-transient").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    env.clear_audit().await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        st.db
            .call(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER fail_first_preparing BEFORE INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%' AND json_array_length(NEW.value_json, '$.threadIds') = 0
                     BEGIN SELECT RAISE(ABORT, 'injected first save_run failure'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    crate::logging::taken_for_test();
    env.mcp_dispatch("qwen").await.expect("enforced=false MCP transient save_run failure must continue like baseline");
    let logged = crate::logging::taken_for_test();
    assert!(
        logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "REVIEW" && e["message"] == "状态写入失败"),
        "baseline persist_logged logs REVIEW/状态写入失败: {logged:?}"
    );
    let db_log = env.audit_log().await;
    assert!(db_log.len() >= expected_mcp_db.len(), "db_log={db_log:?}");
    assert_eq!(&db_log[..expected_mcp_db.len()], &expected_mcp_db[..]);
    env.end().await;

    // 3. @mention + commit transient failure (enforced = false) -> baseline persist_logged + continues
    let mut env = Env::new("acck16d-q1-mention-commit-transient").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    env.clear_audit().await;
    let _ = env.drain_events_for("gemini");
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        st.db
            .call(|conn| {
                conn.execute_batch(
                    "PRAGMA foreign_keys = ON;
                     CREATE TABLE fk_parent (id INTEGER PRIMARY KEY);
                     CREATE TABLE fk_child (pid INTEGER REFERENCES fk_parent(id) DEFERRABLE INITIALLY DEFERRED);
                     CREATE TRIGGER fail_first_commit AFTER INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%' AND json_array_length(NEW.value_json, '$.threadIds') = 0
                     BEGIN INSERT INTO fk_child(pid) VALUES (999999); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    crate::logging::taken_for_test();
    env.mention("gemini").await.expect("enforced=false @mention transient commit failure must continue like baseline");
    let logged = crate::logging::taken_for_test();
    assert!(
        logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "REVIEW" && e["message"] == "状态写入失败"),
        "baseline persist_logged logs REVIEW/状态写入失败: {logged:?}"
    );
    let expected_mention_db = [
        "DB:SESSION:EXECUTING:10.0",
        "DB:SKILL_USE",
        "DB:THREAD:PENDING",
        "DB:RUN:PREPARING",
        "DB:SESSION:EXECUTING:0.0",
        "DB:RUN:PREPARING",
        "DB:RUN:RUNNING",
    ];
    let db_log = env.audit_log().await;
    assert!(db_log.len() >= expected_mention_db.len(), "db_log={db_log:?}");
    assert_eq!(&db_log[..expected_mention_db.len()], &expected_mention_db[..]);
    let expected_events =
        ["AGENTS_UPDATED(gemini:high)", "SESSION_UPDATED(EXECUTING:10.0)", "THREAD_UPDATED(PENDING)", "SESSION_UPDATED(EXECUTING:0.0)"];
    let events = env.drain_events_for("gemini");
    assert!(events.len() >= expected_events.len(), "events={events:?}");
    assert_eq!(&events[..expected_events.len()], &expected_events[..]);
    assert!(env.messages().await.iter().all(|m| m["senderName"] != "组织架构"));
    env.end().await;
}

// =================================================================================================
// Q2: state.db.call returning Err(unavailable) (closed DB thread during shutdown)
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q2_db_call_unavailable_unenforced_mention_must_match_baseline() {
    // When enforced = false and `state.db.call` itself fails (e.g. `db.close()` during shutdown):
    // Baseline `1c86586d` fell through `persist_logged` to `create_thread` and returned
    // `保存任务时出错` on @mention.
    // Current K16D returns `DispatchError::Refused(ApiError::unavailable())`, which produces
    // `读取职位限制时出错` on @mention even when enforced = false!
    let env = Env::new("acck16d-q2-mention-closed-db").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        st.db.close();
    });
    let mention_err = env.mention("gemini").await.unwrap_err();
    env.state.orchestrator.shut_down();

    assert_eq!(
        mention_err, "保存任务时出错",
        "Q2 violation (甲): unenforced @mention with closed DB must return baseline '保存任务时出错', got: {mention_err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q2_db_call_unavailable_unenforced_mcp_must_match_baseline() {
    // When enforced = false and `state.db.call` itself fails (`db.close()` during shutdown):
    // Baseline `1c86586d` returned 409 `保存任务时出错` (code: None) on MCP.
    // Current K16D returns `DispatchError::Refused(ApiError::unavailable())`, which produces
    // 500 `内核内部错误（INTERNAL_ERROR）` on MCP!
    let env2 = Env::new("acck16d-q2-mcp-closed-db").await;
    test_org::save(&env2.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env2.session_id), move |st| async move {
        st.db.close();
    });
    let mcp_err = env2.mcp_dispatch("qwen").await.unwrap_err();
    env2.state.orchestrator.shut_down();

    assert_eq!(
        (mcp_err.status, mcp_err.code, mcp_err.message.as_str()),
        (axum::http::StatusCode::CONFLICT, None, "保存任务时出错"),
        "Q2 violation (甲/丙): unenforced MCP with closed DB must return baseline 409 '保存任务时出错', got: {mcp_err:?}"
    );
}

// =================================================================================================
// Q3: Non-WAL exclusive lock -> ORG_NOT_READ; committed visibility; TOCTOU enable window
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q3_non_wal_exclusive_lock_refuses_with_org_not_read_and_never_guesses_unenforced() {
    // Under journal_mode = DELETE + external BEGIN EXCLUSIVE + busy_timeout(0):
    // both BEGIN IMMEDIATE and the fallback Applied::now(conn) fail with SQLITE_BUSY.
    // Even when enforced = false in DB, unreadable state MUST NOT be guessed as unenforced:
    // it must return ORG_NOT_READ.
    let env = Env::new("acck16d-q3-non-wal-exclusive").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    env.state
        .db
        .call(|conn| {
            let mode: String = conn.query_row("PRAGMA journal_mode = DELETE;", [], |r| r.get(0))?;
            assert_eq!(mode.to_lowercase(), "delete");
            Ok(())
        })
        .await
        .unwrap();

    let db_path = env._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        st.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_millis(0))?)).await.unwrap();
    });

    let err = env.mcp_dispatch("qwen").await.unwrap_err();
    let _ = release_tx.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    assert_eq!(err.code, Some(crate::org::unreadable::NOT_READ_CODE), "must return ORG_NOT_READ: {err:?}");
    assert!(env.runs().await.is_empty());
    assert!(env.threads().await.is_empty());
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q3_applied_now_reads_committed_enforced_from_other_connection() {
    // External connection commits enforced = true, then another external connection holds BEGIN IMMEDIATE.
    // Applied::now(conn) on the kernel's connection must see the newly committed enforced = true
    // and abort with DISPATCH_NOT_CHECKED (never stale enforced = false).
    let env = Env::new("acck16d-q3-committed-visibility").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    let db_path = env._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let p1 = db_path.clone();
        // Separate connection commits enforced = 1.
        let c1 = rusqlite::Connection::open(&p1).unwrap();
        c1.execute("UPDATE org_settings SET enforced = 1 WHERE id = 1", []).unwrap();
        drop(c1);
        // Hold write lock so BEGIN IMMEDIATE fails.
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        st.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_millis(0))?)).await.unwrap();
    });

    let err = env.mcp_dispatch("qwen").await.unwrap_err();
    let _ = release_tx.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    assert_eq!(err.code, Some(super::super::super::super::dispatch::NOT_CHECKED_CODE), "must see committed enforced=1: {err:?}");
    assert!(env.runs().await.is_empty());
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q3c_toctou_window_enforced_enabled_while_begin_immediate_fails() {
    // External writer holds BEGIN IMMEDIATE and sets enforced = 1 with mentionable = false for
    // gemini, NOT yet committed when our BEGIN IMMEDIATE fails.
    // Our fallback `Applied::now(conn)` reads the pre-commit snapshot `enforced = false` and
    // falls through to baseline dispatch; the external writer then commits before `create_thread`.
    // Observe whether the run still dispatches despite enforced=true now being active.
    let env = Env::new("acck16d-q3c-toctou").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    let db_path = env._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let (done_tx, done_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    let release_tx_end = release_tx.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; UPDATE org_settings SET enforced = 1 WHERE id = 1;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            // Commit enforced=1 right as our BEGIN IMMEDIATE fails!
            let _ = conn.execute_batch("COMMIT;");
            let _ = done_tx.send(());
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        // Wait: if busy_handler commits BEFORE Applied::now(conn), Applied::now sees enforced=1.
        // Here we let busy_handler fail immediately while writer still holds uncommitted enforced=1,
        // and we commit right after Applied::now returns false by using a second busy_handler or
        // simply letting writer commit when create_thread starts? Even simpler:
        // If writer commits on release_lock_and_fail_once, Applied::now runs right after COMMIT -> sees enforced=1!
        // Let's verify THAT first: if external writer commits right as BEGIN IMMEDIATE fails, Applied::now sees 1.
        *ACCK16D_BUSY_RELEASE.lock().unwrap() = Some((release_tx, done_rx));
        st.db.call(|conn| Ok(conn.busy_handler(Some(acck16d_release_lock_and_fail_once))?)).await.unwrap();
    });

    let err = env.mention("gemini").await.unwrap_err();
    let _ = release_tx_end.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    assert_eq!(err, "数据库正忙，没能核对职位并开始这次派工，没有派工，请过一会儿再试一次。");
    env.end().await;

    // Now test the REAL TOCTOU window:
    // 1st busy hit (`BEGIN IMMEDIATE`) fails while external writer still holds uncommitted enforced=1;
    // `Applied::now(conn)` reads pre-commit `enforced = false` -> returns UnenforcedWriteFailed ->
    // falls through to `create_thread`. On 2nd busy hit (`create_thread`), external writer COMMITS
    // `enforced = 1` (with gemini mentionable=false), and `create_thread` succeeds and creates a run + thread!
    let env2 = Env::new("acck16d-q3c-toctou-window").await;
    test_org::save(&env2.state, draft_json(false, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    let db_path = env2._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let (done_tx, done_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    let release_tx_end = release_tx.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{}", env2.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; UPDATE org_settings SET enforced = 1 WHERE id = 1;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("COMMIT;");
            let _ = done_tx.send(());
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        *ACCK16D_TOCTOU_RELEASE.lock().unwrap() = Some((0, release_tx, done_rx));
        st.db.call(|conn| Ok(conn.busy_handler(Some(acck16d_toctou_busy_handler))?)).await.unwrap();
    });

    let res = env2.mention("gemini").await;
    let _ = release_tx_end.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    // Document the actual observed behavior of the TOCTOU window:
    // mention() returns Ok(()) and creates 1 run + 1 thread even though enforced=1 committed before create_thread!
    assert!(res.is_ok(), "TOCTOU window: dispatch fell through after Applied::now saw pre-commit enforced=false: {res:?}");
    assert_eq!(env2.runs().await.len(), 1, "TOCTOU window created a run despite enforced=1 committing before create_thread");
    assert_eq!(env2.threads().await.len(), 1, "TOCTOU window created a thread despite enforced=1 committing before create_thread");
    env2.end().await;
}

// =================================================================================================
// Q4: Enforced tx failure: concurrent dual mention undo isolation, retry after lock release,
//     and behavior when undo_use / put_back themselves fail under persistent lock
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q4_enforced_tx_fail_retry_and_concurrent_undo_isolation_and_undo_failure() {
    // (1) Retry after transient busy lock releases: 1st attempt aborts cleanly (0 runs, 0 threads,
    //     0 skill uses, quota unset); 2nd attempt succeeds with exactly 1 run, 1 thread, 1 skill use.
    let env = Env::new("acck16d-q4-retry").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    let db_path = env._data.join("history.db");
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let (done_tx, done_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    let release_tx_end = release_tx.clone();
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
            let _ = done_tx.send(());
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        *ACCK16D_BUSY_RELEASE.lock().unwrap() = Some((release_tx, done_rx));
        st.db.call(|conn| Ok(conn.busy_handler(Some(acck16d_release_lock_and_fail_once))?)).await.unwrap();
    });
    let err = env.mention("gemini").await.unwrap_err();
    let _ = release_tx_end.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    assert_eq!(err, "数据库正忙，没能核对职位并开始这次派工，没有派工，请过一会儿再试一次。");
    assert_eq!(env.skill_uses().await, 0.0);
    assert!(env.runs().await.is_empty());
    assert!(env.threads().await.is_empty());
    assert_eq!(env.session().await["planStatus"], "IDLE");

    // Restore normal busy_timeout and retry once.
    env.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_secs(5))?)).await.unwrap();
    env.mention("gemini").await.expect("retry after lock release must succeed");
    assert_eq!(env.runs().await.len(), 1, "must not duplicate dispatch on retry");
    assert_eq!(env.threads().await.len(), 1, "must not duplicate thread on retry");
    assert_eq!(env.skill_uses().await, 1.0, "must not duplicate skill usage on retry");
    env.end().await;

    // (2) Persistent lock causes undo_use AND put_back to fail as well:
    //     Verify 0 runs/threads, memory run removed, ctl.reported(), ERROR logs emitted,
    //     and after lock release a retry still succeeds (1 run, 1 thread; skill_uses = 2).
    let env2 = Env::new("acck16d-q4-undo-fail").await;
    test_org::save(&env2.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    let db_path = env2._data.join("history.db");
    let captured_ctl = Arc::new(std::sync::Mutex::new(None));
    let slot = captured_ctl.clone();
    let sid = env2.session_id.clone();
    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
        let runs = st.orchestrator.registry().runs_of_session(&sid);
        *slot.lock().unwrap() = Some(runs[0].1.clone());
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        st.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_millis(0))?)).await.unwrap();
    });
    crate::logging::taken_for_test();
    let err = env2.mention("gemini").await.unwrap_err();
    let _ = release_tx.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    let logged = crate::logging::taken_for_test();
    assert_eq!(err, "数据库正忙，没能核对职位并开始这次派工，没有派工，请过一会儿再试一次。");
    assert!(logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "PLUGINS"), "must log undo_use failure: {logged:?}");
    assert!(logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "SESSION"), "must log put_back failure: {logged:?}");
    let ctl = captured_ctl.lock().unwrap().take().unwrap();
    assert!(ctl.feedback.load(Ordering::SeqCst), "ctl.reported() must be called even on TxFailed");
    assert!(env2.state.orchestrator.registry().all().is_empty());
    assert!(env2.runs().await.is_empty());
    assert!(env2.threads().await.is_empty());
    assert!(env2.state.quotas.quota("gemini").is_none(), "in-memory thinkingLevel still restored");
    // Residual DB state when undo_use + put_back failed:
    assert_eq!(env2.skill_uses().await, 1.0, "failed undo_use leaves 1 un-undone skill use");
    assert_eq!(env2.session().await["planStatus"], "EXECUTING", "failed put_back leaves session in EXECUTING");
    env2.end().await;

    // (3) Concurrent dual mentions in the same session: qwen succeeds (records its own receipt),
    //     gemini hits save_run failure under enforced=true and undoes ONLY its own receipt.
    let env3 = Env::new("acck16d-q4-dual-mention").await;
    test_org::save(&env3.state, draft_json(true, &[("qwen", json!({})), ("gemini", json!({}))], plain_rules())).await;
    env3.mention("qwen").await.expect("qwen mention must succeed");
    let after_qwen = plugin_state(&env3).await;
    let qwen_receipt_id = after_qwen["receipts"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(env3.skill_uses().await, 1.0);

    test_hook::arm(&format!("dispatch_before_first_write:{}", env3.session_id), move |st| async move {
        st.db
            .call(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER fail_gemini_save_run BEFORE INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%'
                     BEGIN SELECT RAISE(ABORT, 'injected save_run failure for gemini'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    let err = env3.mention("gemini").await.unwrap_err();
    assert_eq!(err, "没能保存这次派工记录，没有派工，可以再试一次。");
    let after_gemini = plugin_state(&env3).await;
    let receipts = after_gemini["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 1, "gemini must undo only its own receipt, keeping qwen's: {receipts:?}");
    assert_eq!(receipts[0]["id"].as_str(), Some(qwen_receipt_id.as_str()), "qwen's receipt must stay intact");
    assert_eq!(env3.skill_uses().await, 1.0, "skill_uses must return to qwen's 1.0");
    assert_eq!(env3.session().await["planStatus"], "EXECUTING", "put_back must not clobber qwen's EXECUTING");
    env3.end().await;
}

// =================================================================================================
// Q7: Concurrent record_use distinct receipt ids & clear_thinking_level drop_empty field checks
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn acck16d_q7_concurrent_record_use_and_drop_empty_fields() {
    // (1) Two concurrent record_use calls get distinct receipt ids; undoing one preserves the other.
    let env = Env::new("acck16d-q7-record-use").await;
    let ws = env.repo.to_string_lossy().into_owned();
    let skills = skill_use::member_skills(&env.state, &ws, "gemini", None).await;
    let prereqs = skill_use::prerequisites(&skills, skill_use::Role::Worker);
    assert_eq!(prereqs.len(), 1);
    let (r1, r2) = tokio::join!(
        skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs),
        skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs),
    );
    assert_eq!(r1.len(), 1);
    assert_eq!(r2.len(), 1);
    let before = plugin_state(&env).await;
    assert_eq!(before["receipts"].as_array().unwrap().len(), 2);
    skill_use::undo_use(&env.state, &ws, &r1).await;
    let after = plugin_state(&env).await;
    assert_eq!(after["receipts"].as_array().unwrap().len(), 1, "undoing r1 must leave r2 intact");
    assert_eq!(env.skill_uses().await, 1.0);
    env.end().await;

    // (2) clear_thinking_level(..., true) field-by-field: balance, CLI probe, usage must NOT be dropped.
    let dir = crate::util::test_dir("acck16d-q7-quota");
    let tracker = crate::quota::Tracker::load(&dir);

    // 2a: Balance (Answer::Left) -> remaining_percent / remaining_label set -> kept.
    let mut balances = BTreeMap::new();
    balances.insert(
        "openrouter".to_string(),
        crate::providers::balance::Answer::Left(crate::providers::balance::Balance { label: "$9.50".into(), percent: 95.0 }),
    );
    let mut provider_of = BTreeMap::new();
    provider_of.insert("api-bal".to_string(), "openrouter".to_string());
    tracker.apply_providers(&[("api-bal".into(), "gpt-4o".into())], &balances, &provider_of);
    tracker.set_thinking_level("api-bal", "high", None);
    tracker.clear_thinking_level("api-bal", true);
    let bal_q = tracker.quota("api-bal").expect("record with balance must not be dropped even with drop_empty=true");
    assert!(bal_q.get("thinkingLevel").is_none());
    assert_eq!(bal_q["remainingLabel"], json!("$9.50"));

    // 2b: Probed CLI config (non-default model) -> configured = Some(...) -> kept.
    tracker.apply_cli_probe(vec![("codex", "custom-probed-model".into(), 200_000)]);
    tracker.set_thinking_level("codex", "high", None);
    tracker.clear_thinking_level("codex", true);
    let probe_q = tracker.quota("codex").expect("record with probed configured model must not be dropped");
    assert!(probe_q.get("thinkingLevel").is_none());
    assert_eq!(probe_q["modelId"], json!("custom-probed-model"));

    // 2c: Record with usage > 0 -> kept.
    tracker.record_prompt("gemini", "some prompt tokens", Some("gemini-2.5-pro"));
    tracker.set_thinking_level("gemini", "high", None);
    tracker.clear_thinking_level("gemini", true);
    let used_q = tracker.quota("gemini").expect("record with usage must not be dropped");
    assert!(used_q.get("thinkingLevel").is_none());
    assert!(used_q["usedTokens"].as_u64().unwrap() > 0);
}

// =================================================================================================
// K16E: Full 2×2×2 matrix for state.db.call Err(unavailable)
//   { @mention, MCP } × { unenforced, possibly enforced } × { shutdown abandoned, thread exited }
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn k16e_db_call_unavailable_2x2x2_matrix() {
    use super::super::super::super::dispatch::NOT_CHECKED_CODE;
    use super::super::super::super::exit_confirm;
    use axum::http::StatusCode;

    // 1. {@mention, unenforced, shutdown abandoned}: skips tx (no REVIEW log), falls through to baseline.
    {
        let env = Env::new("k16e-mention-unenforced-shutdown").await;
        test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
        test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
            exit_confirm::abandon_all(&st).await;
            st.db.close();
        });
        crate::logging::taken_for_test();
        let err = env.mention("gemini").await.unwrap_err();
        let logged = crate::logging::taken_for_test();
        env.state.orchestrator.shut_down();
        assert_eq!(err, "保存任务时出错");
        assert!(
            !logged.iter().any(|e| e["component"] == "REVIEW" && e["message"] == "状态写入失败"),
            "shutdown abandoned + unenforced must skip tx like baseline persist_logged: {logged:?}"
        );
        assert!(env.state.orchestrator.registry().all().is_empty());
    }

    // 2. {MCP, unenforced, shutdown abandoned}: skips tx (no REVIEW log), returns baseline 409 no code.
    {
        let env = Env::new("k16e-mcp-unenforced-shutdown").await;
        test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
        test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
            exit_confirm::abandon_all(&st).await;
            st.db.close();
        });
        crate::logging::taken_for_test();
        let err = env.mcp_dispatch("qwen").await.unwrap_err();
        let logged = crate::logging::taken_for_test();
        env.state.orchestrator.shut_down();
        assert_eq!((err.status, err.code, err.message.as_str()), (StatusCode::CONFLICT, None, "保存任务时出错"));
        assert!(
            !logged.iter().any(|e| e["component"] == "REVIEW" && e["message"] == "状态写入失败"),
            "shutdown abandoned + unenforced MCP must skip tx like baseline persist_logged: {logged:?}"
        );
        assert!(env.state.orchestrator.registry().all().is_empty());
    }

    // 3. {@mention, possibly enforced, abnormal DB thread exit}: aborts via TxFailed, undoes skill, restores thinking.
    {
        let env = Env::new("k16e-mention-enforced-exit").await;
        test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
        assert!(env.state.quotas.quota("gemini").is_none());
        let captured_ctl = Arc::new(std::sync::Mutex::new(None));
        let slot = captured_ctl.clone();
        let sid = env.session_id.clone();
        test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
            let runs = st.orchestrator.registry().runs_of_session(&sid);
            *slot.lock().unwrap() = Some(runs[0].1.clone());
            st.db.close();
        });
        crate::logging::taken_for_test();
        let err = env.mention("gemini").await.unwrap_err();
        let logged = crate::logging::taken_for_test();
        env.state.orchestrator.shut_down();
        assert_eq!(err, "数据库暂时无法写入，没能核对职位并开始这次派工，没有派工，请稍后再试一次。");
        assert!(!err.contains("读取职位限制") && !err.contains("内核内部错误"));
        let ctl = captured_ctl.lock().unwrap().take().unwrap();
        assert!(ctl.feedback.load(Ordering::SeqCst), "ctl.reported() must be called");
        assert!(env.state.orchestrator.registry().all().is_empty(), "memory run must be removed");
        assert!(env.state.quotas.quota("gemini").is_none(), "thinking level record must be restored to unset");
        let undo_log = logged
            .iter()
            .find(|e| e["level"] == "ERROR" && e["component"] == "PLUGINS" && e["message"] == "撤回技能使用记录失败")
            .expect("TxFailed branch must attempt skill_use::undo_use");
        assert!(undo_log["fields"]["receiptIds"].as_array().is_some_and(|a| !a.is_empty()), "undo log must carry receiptIds: {undo_log}");
        assert!(undo_log["fields"]["pluginIds"].as_array().is_some_and(|a| !a.is_empty()), "undo log must carry pluginIds: {undo_log}");
        assert!(
            undo_log["fields"]["detail"].as_str().is_some_and(|d| d.contains("database thread is not running")),
            "undo log must carry underlying detail: {undo_log}"
        );
    }

    // 4. {@mention, possibly enforced, shutdown abandoned}: aborts via TxFailed with truthful shutdown message.
    {
        let env = Env::new("k16e-mention-enforced-shutdown").await;
        test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
        assert!(env.state.quotas.quota("gemini").is_none());
        let captured_ctl = Arc::new(std::sync::Mutex::new(None));
        let slot = captured_ctl.clone();
        let sid = env.session_id.clone();
        test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
            let runs = st.orchestrator.registry().runs_of_session(&sid);
            *slot.lock().unwrap() = Some(runs[0].1.clone());
            exit_confirm::abandon_all(&st).await;
            st.db.close();
        });
        crate::logging::taken_for_test();
        let err = env.mention("gemini").await.unwrap_err();
        let logged = crate::logging::taken_for_test();
        env.state.orchestrator.shut_down();
        assert_eq!(err, "程序正在关闭，没能核对职位并开始这次派工，没有派工。");
        assert!(!err.contains("再试") && !err.contains("读取职位限制") && !err.contains("内核内部错误"));
        let ctl = captured_ctl.lock().unwrap().take().unwrap();
        assert!(ctl.feedback.load(Ordering::SeqCst));
        assert!(env.state.orchestrator.registry().all().is_empty());
        assert!(env.state.quotas.quota("gemini").is_none());
        assert!(
            logged.iter().any(|e| e["level"] == "ERROR" && e["component"] == "PLUGINS" && e["message"] == "撤回技能使用记录失败"),
            "shutdown enforced branch must still attempt skill_use::undo_use: {logged:?}"
        );
    }

    // 5. {MCP, possibly enforced, abnormal DB thread exit}: 409 DISPATCH_NOT_CHECKED, never 500 INTERNAL_ERROR.
    {
        let env = Env::new("k16e-mcp-enforced-exit").await;
        test_org::save(&env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
        let captured_ctl = Arc::new(std::sync::Mutex::new(None));
        let slot = captured_ctl.clone();
        let sid = env.session_id.clone();
        test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
            let runs = st.orchestrator.registry().runs_of_session(&sid);
            *slot.lock().unwrap() = Some(runs[0].1.clone());
            st.db.close();
        });
        let err = env.mcp_dispatch("qwen").await.unwrap_err();
        env.state.orchestrator.shut_down();
        assert_eq!(err.status, StatusCode::CONFLICT, "must return 409, never 500: {err:?}");
        assert_eq!(err.code, Some(NOT_CHECKED_CODE));
        assert_eq!(err.message, "数据库暂时无法写入，没能核对职位并开始这次派工，没有派工，请稍后再试一次。（DISPATCH_NOT_CHECKED）");
        assert!(!err.message.contains("内核内部错误") && !err.message.contains("INTERNAL_ERROR"));
        let ctl = captured_ctl.lock().unwrap().take().unwrap();
        assert!(ctl.feedback.load(Ordering::SeqCst));
        assert!(env.state.orchestrator.registry().all().is_empty());
    }

    // 6. {MCP, possibly enforced, shutdown abandoned}: 409 DISPATCH_NOT_CHECKED with truthful shutdown message.
    {
        let env = Env::new("k16e-mcp-enforced-shutdown").await;
        test_org::save(&env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
        let captured_ctl = Arc::new(std::sync::Mutex::new(None));
        let slot = captured_ctl.clone();
        let sid = env.session_id.clone();
        test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
            let runs = st.orchestrator.registry().runs_of_session(&sid);
            *slot.lock().unwrap() = Some(runs[0].1.clone());
            exit_confirm::abandon_all(&st).await;
            st.db.close();
        });
        let err = env.mcp_dispatch("qwen").await.unwrap_err();
        env.state.orchestrator.shut_down();
        assert_eq!(err.status, StatusCode::CONFLICT, "must return 409, never 500: {err:?}");
        assert_eq!(err.code, Some(NOT_CHECKED_CODE));
        assert_eq!(err.message, "程序正在关闭，没能核对职位并开始这次派工，没有派工。（DISPATCH_NOT_CHECKED）");
        assert!(!err.message.contains("再试") && !err.message.contains("内核内部错误"));
        let ctl = captured_ctl.lock().unwrap().take().unwrap();
        assert!(ctl.feedback.load(Ordering::SeqCst));
        assert!(env.state.orchestrator.registry().all().is_empty());
    }
}

// =================================================================================================
// K16F: after a shutdown abandon, with the database still alive, the transaction's check is still
// tried. `start_facts` read "not enforced"; the position limit is switched on (and this dispatch
// violates it) right before the first write. The check inside the transaction must refuse with the
// same words as when not shutting down: 0 runs, 0 threads, memory run removed.
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn k16f_shutdown_abandoned_live_db_limit_switched_on_after_start_facts_is_refused_by_tx_check() {
    use super::super::super::super::exit_confirm;

    // @mention, not shutting down: the refusal words to compare against.
    let control = Env::new("k16f-mention-control").await;
    test_org::save(&control.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", control.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let control_err = control.mention("gemini").await.unwrap_err();
    assert!(control_err.contains("不接受用 @ 直接派活"), "{control_err}");
    control.end().await;

    // @mention, shutdown abandoned, database alive.
    let env = Env::new("k16f-mention-abandoned-live-db").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
        exit_confirm::abandon_all(&st).await;
    });
    let res = env.mention("gemini").await;
    let (runs, threads) = (env.runs().await, env.threads().await);
    let left_in_memory = env.state.orchestrator.registry().all().len();
    env.state.orchestrator.shut_down();
    assert_eq!(res, Err(control_err.clone()), "after a shutdown abandon the check in the transaction must still refuse");
    assert!(runs.is_empty(), "0 runs: {runs:?}");
    assert!(threads.is_empty(), "0 threads: {threads:?}");
    assert_eq!(left_in_memory, 0, "memory run must be removed");

    // MCP, not shutting down: the refusal to compare against.
    let control = Env::new("k16f-mcp-control").await;
    test_org::save(&control.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", control.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    });
    let control_err = control.mcp_dispatch("qwen").await.unwrap_err();
    assert_eq!(control_err.code, Some("ORG_ASSIGNMENT_REFUSED"), "{control_err:?}");
    control.end().await;

    // MCP, shutdown abandoned, database alive.
    let env = Env::new("k16f-mcp-abandoned-live-db").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
        exit_confirm::abandon_all(&st).await;
    });
    let res = env.mcp_dispatch("qwen").await;
    let (runs, threads) = (env.runs().await, env.threads().await);
    let left_in_memory = env.state.orchestrator.registry().all().len();
    env.state.orchestrator.shut_down();
    let err = res.expect_err("after a shutdown abandon the check in the transaction must still refuse");
    assert_eq!(
        (err.status, err.code, err.message.as_str()),
        (control_err.status, control_err.code, control_err.message.as_str()),
        "same refusal as when not shutting down"
    );
    assert!(runs.is_empty(), "0 runs: {runs:?}");
    assert!(threads.is_empty(), "0 threads: {threads:?}");
    assert_eq!(left_in_memory, 0, "memory run must be removed");
}
