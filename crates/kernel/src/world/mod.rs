//! The small world (stages 2 and 3): the office's name, member profiles, the coin ledger with its
//! balances, the built-in catalog, purchases, equipment, the office layout and milestones. Data lives in the world tables of
//! `history.db` (sql/007_world.sql and sql/009_world_*.sql); amounts are whole coins.
//!
//! Hook points outside this folder, all placed once by the skeleton:
//! - `main.rs`: `world::events::start`, then `world::check_at_start` (the start-up check with
//!   its background retries), once the shared state exists and before anyone connects;
//! - `routes.rs`: `world::routes::routes` in the route chain;
//! - `db.rs`: `world::events::hand_off` after every job of the database thread;
//! - `orchestrator/runs.rs`: `world::payroll::on_merged` in `save_run`;
//! - `server.rs`: `Hub::broadcast` tells `world::events` how many members an `AGENTS_UPDATED` lists
//!   as available (`Hub::watch_team`).
//!
//! Every other part of the world is changed only inside this folder.

use std::sync::atomic::{AtomicU8, Ordering};

use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::json;

use crate::error::{ApiError, ApiResult};
use crate::logging;

// Every part is wired: what nobody calls is a warning here as anywhere else. Two still hold helpers only their own tests
// use (catalog: `is_purchasable`, `apparel_slot`, `version`; validate: `APPAREL_SLOTS`, `is_apparel_slot`).
#[allow(dead_code)]
pub mod catalog;
pub mod equip;
pub mod events;
pub mod layout;
pub mod ledger;
pub mod milestones;
#[cfg(test)]
mod old_save_tests;
pub mod payroll;
pub mod persona;
pub mod profile;
pub mod purchase;
pub mod recheck;
pub mod routes;
#[allow(dead_code)]
pub mod validate;

/// What the last start-up check (`startup`) found, which decides whether money may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoneyState {
    /// No check has run to the end yet in this process (none started, one is running, or the last
    /// one could not finish, for example because the database was locked). Money waits.
    Unchecked = 0,
    /// The last check ran to the end and found the ledger sound. Money moves.
    Sound = 1,
    /// The last check ran to the end and found the ledger corrupt (a negative sum, purchases and
    /// owned items that do not match). Money waits until someone repairs the file and the kernel
    /// checks again; nothing retries on its own.
    Corrupt = 2,
}

/// The current `MoneyState`. It starts `Unchecked` in every process (fail closed). While it is
/// not `Sound`, the money routes answer 503 `WORLD_LEDGER_CORRUPT` and payroll waits for a
/// sound check; everything else, the world routes that move no money included, works as usual.
static MONEY: AtomicU8 = AtomicU8::new(MoneyState::Unchecked as u8);

fn set_money(state: MoneyState) {
    MONEY.store(state as u8, Ordering::SeqCst);
}

pub fn money_state() -> MoneyState {
    match MONEY.load(Ordering::SeqCst) {
        1 => MoneyState::Sound,
        2 => MoneyState::Corrupt,
        _ => MoneyState::Unchecked,
    }
}

/// Whether money must not move (`money_state()` is not `Sound`); the tests' shorthand.
#[cfg(test)]
pub fn ledger_corrupt() -> bool {
    money_state() != MoneyState::Sound
}

/// Held by the test that sets the corrupt flag and by tests whose outcome reads it (payroll
/// through `save_run`, the world routes), so they never see each other's flag.
#[cfg(test)]
pub static CORRUPT_FLAG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// For tests holding `CORRUPT_FLAG_TEST_LOCK` that need money open without running `startup`
/// (the flag starts closed in every process).
#[cfg(test)]
pub fn open_money_for_test() {
    set_money(MoneyState::Sound);
}

/// The answer of every money route while money waits: 503 `WORLD_LEDGER_CORRUPT` in both cases,
/// with a message that says which.
pub fn ensure_ledger_ok() -> ApiResult<()> {
    let message = match money_state() {
        MoneyState::Sound => return Ok(()),
        MoneyState::Unchecked => "小世界启动核对尚未完成，暂时不能买东西，请稍后再试",
        MoneyState::Corrupt => "小世界账本数据异常，请检查数据库",
    };
    Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, message, Some("WORLD_LEDGER_CORRUPT")))
}

/// The start-up check as the kernel runs it, once the shared state exists and before anyone
/// connects: `startup` on the database thread, and when it could not run to the end, the
/// background retries of `recheck` until one does.
pub async fn check_at_start(state: &crate::server::Shared) {
    if state.db.call(|conn: &mut Connection| startup(conn)).await.is_err() {
        recheck::spawn(state);
    }
    // Nothing announces the members that are there from the start.
    if let Ok(agents) = state.agents(None).await {
        state.hub.tell_team(&agents);
    }
}

/// What `startup` found and did.
#[derive(Debug, PartialEq, Eq)]
pub struct Startup {
    pub balances: ledger::Reconciled,
    /// Mismatches between purchases and owned items (`ledger::check_inventory`); any makes the
    /// ledger corrupt, since neither side can be rebuilt from the other.
    pub inventory: Vec<String>,
    /// Salary entries written for merged runs that were missed (see `payroll::back_pay`).
    pub back_paid: usize,
}

/// The start-up check, in one IMMEDIATE transaction on the database thread: the balances are
/// checked against the ledger (and rebuilt from it when they differ), purchases are checked
/// against the owned items, then salaries that a failed write left out are paid and milestones not
/// yet stored are recorded (`milestones`). The kernel runs
/// it once after `runs::recover`, before anyone connects (`check_at_start`); when it returns an
/// error it could not run to the end, money stays `Unchecked` and `recheck` calls it again in the
/// background until one call runs to the end. A call that runs to the end sets `Sound` or
/// `Corrupt`; with a corrupt ledger (a negative sum, or purchases and owned items that do not
/// match) nothing is changed or paid and the money routes answer 503 until a later check, after a
/// repair, finds it sound.
pub fn startup(conn: &mut Connection) -> ApiResult<Startup> {
    set_money(MoneyState::Unchecked);
    let result = check_and_back_pay(conn);
    if let Err(error) = &result {
        logging::error("WORLD", "小世界启动核对没能完成，涉及金钱的接口暂停，重新核对成功后恢复", json!({ "error": error.message }));
    }
    result
}

/// `startup` without its fail-closed frame: the state is set only at the end.
fn check_and_back_pay(conn: &mut Connection) -> ApiResult<Startup> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let balances = ledger::reconcile(&tx)?;
    let inventory = ledger::check_inventory(&tx)?;
    let corrupt = matches!(balances, ledger::Reconciled::Corrupt { .. }) || !inventory.is_empty();
    let back_paid = match (corrupt, economy_started_at(&tx)?) {
        (false, Some(started)) => payroll::back_pay(&tx, started)?,
        _ => 0,
    };
    if !corrupt {
        milestones::settle(&tx, milestones::Moment::Startup);
    }
    tx.commit()?;
    set_money(if corrupt { MoneyState::Corrupt } else { MoneyState::Sound });
    match &balances {
        ledger::Reconciled::Consistent => {}
        ledger::Reconciled::Rebuilt { accounts } => {
            logging::warn("WORLD", "余额与账本不一致，已按账本重建", json!({ "accounts": accounts }))
        }
        ledger::Reconciled::Corrupt { accounts } => {
            logging::error("WORLD", "账本算出负余额，小世界接口暂停服务", json!({ "accounts": accounts }))
        }
    }
    if !inventory.is_empty() {
        logging::error("WORLD", "购买记录与库存对不上，小世界接口暂停服务", json!({ "problems": inventory }));
    }
    if back_paid > 0 {
        logging::info("WORLD", "已补记漏发的薪水", json!({ "count": back_paid }));
    }
    Ok(Startup { balances, inventory, back_paid })
}

/// When salaries started (the moment of the upgrade to version 7, carried through version 9); runs merged earlier are never
/// paid. `None` only if the profile row is missing.
pub fn economy_started_at(conn: &Connection) -> ApiResult<Option<i64>> {
    Ok(conn.query_row("SELECT economy_started_at FROM world_profile WHERE id = 1", [], |r| r.get(0)).optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util;

    /// The only test that touches the process-wide corrupt flag.
    #[test]
    fn startup_checks_balances_and_flags_a_corrupt_ledger() {
        let _flag = CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut conn = util::test_conn("world-startup");
        let started = economy_started_at(&conn).unwrap().unwrap();
        assert!(started > 0);
        assert_eq!(startup(&mut conn).unwrap(), Startup { balances: ledger::Reconciled::Consistent, inventory: vec![], back_paid: 0 });
        assert!(!ledger_corrupt() && ensure_ledger_ok().is_ok());
        assert!(conn.is_autocommit(), "the transaction is closed");

        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES ('salary:r:t', 'salary', 'codex', 200, 180, 20, 'r', 't', 2, 0, 2, 1, 10)",
            [],
        )
        .unwrap();
        conn.execute("UPDATE world_balances SET balance = 1 WHERE account = 'treasury'", []).unwrap();
        let rebuilt = startup(&mut conn).unwrap();
        assert_eq!(rebuilt.balances, ledger::Reconciled::Rebuilt { accounts: vec!["treasury".into()] });
        // 200 more: the first delivery's milestone, found by the same check.
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 20 + 200, "members": { "codex": 180 } }));

        // A hand-edited file whose ledger sums below zero: nothing changes, the world routes stop.
        conn.execute_batch("DROP TRIGGER world_ledger_post;").unwrap();
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:x', 'purchase', 'codex', 500, -500, 0, 'i', '{}', 1)",
            [],
        )
        .unwrap();
        let corrupt = startup(&mut conn).unwrap();
        assert_eq!(corrupt.balances, ledger::Reconciled::Corrupt { accounts: vec!["member:codex".into()] });
        assert_eq!(corrupt.inventory, vec!["purchase 3 has 0 owned items".to_string()]);
        assert!(ledger_corrupt());
        let error = ensure_ledger_ok().unwrap_err();
        assert_eq!((error.status, error.code), (StatusCode::SERVICE_UNAVAILABLE, Some("WORLD_LEDGER_CORRUPT")));
        assert!(error.message.contains("数据异常"), "{}", error.message);
        assert_eq!(money_state(), MoneyState::Corrupt);
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 20 + 200, "members": { "codex": 180 } }));

        let mut healthy = util::test_conn("world-startup-healthy");
        startup(&mut healthy).unwrap();
        assert!(!ledger_corrupt(), "a later healthy start clears the flag");

        // Balances that add up but an owned item nobody paid for: corrupt as well.
        healthy.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        healthy
            .execute("INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_00000000000000ff', 'furniture.books', 'treasury', 99, 1)", [])
            .unwrap();
        let orphan = startup(&mut healthy).unwrap();
        assert_eq!(orphan.balances, ledger::Reconciled::Consistent);
        assert_eq!(orphan.inventory, vec!["owned item own_00000000000000ff has no purchase or reward entry".to_string()]);
        assert!(ledger_corrupt());
        // The same without an id (a TEXT PRIMARY KEY takes NULL): the check still runs to the end.
        healthy.execute("UPDATE world_owned_items SET id = NULL", []).unwrap();
        assert_eq!(
            startup(&mut healthy).unwrap().inventory,
            vec!["owned item with the id NULL has no purchase or reward entry".to_string()]
        );
        assert_eq!(money_state(), MoneyState::Corrupt);
        let mut fresh = util::test_conn("world-startup-fresh");
        startup(&mut fresh).unwrap();
        assert!(!ledger_corrupt());
    }

    /// Fail closed: a start-up check that cannot run (here another connection holds the write
    /// lock) leaves the money routes shut; a later check that succeeds opens them again.
    #[test]
    fn a_start_up_check_that_fails_keeps_money_shut_until_a_check_succeeds() {
        let _flag = CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut healthy = util::test_conn("world-startup-before-lock");
        startup(&mut healthy).unwrap();
        assert!(!ledger_corrupt(), "a healthy start opens the money routes");

        let dir = util::test_dir("world-startup-locked");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES ('salary:r:t', 'salary', 'codex', 300, 270, 30, 'r', 't', 3, 0, 3, 1, 10)",
            [],
        )
        .unwrap();
        let holder = crate::db::open_database(&dir).unwrap().conn;
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(50)).unwrap();
        assert!(startup(&mut conn).is_err(), "the check cannot take the write lock");
        assert!(ledger_corrupt(), "a check that did not run leaves money shut");
        let error = ensure_ledger_ok().unwrap_err();
        assert_eq!(error.code, Some("WORLD_LEDGER_CORRUPT"));
        assert!(error.message.contains("启动核对尚未完成"), "a check that did not finish is not called corrupt: {}", error.message);
        assert_eq!(money_state(), MoneyState::Unchecked);
        holder.execute_batch("ROLLBACK").unwrap();
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 30, "members": { "codex": 270 } }), "nothing moved");

        // Checking again without a restart: it succeeds and opens the routes.
        assert_eq!(startup(&mut conn).unwrap().balances, ledger::Reconciled::Consistent);
        assert!(!ledger_corrupt() && ensure_ledger_ok().is_ok());
    }
}
