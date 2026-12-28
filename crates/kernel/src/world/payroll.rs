//! Salaries: when a managed run is merged, every task of it pays its last executing member once
//! (`salary:<runId>:<taskId>`), by difficulty tier less reworks and by the multiplier of the member's
//! position, with 20% to the treasury.
//!
//! - Base tier: the complexity assessment the dispatcher uses (`auto`, never the thinking level
//!   the user picked), low 1, medium 2, high 3.
//! - Reworks: the task's attempts with `receipt == "NEEDS_REWORK"` (the member's own check asked
//!   for it) or `rework == "direct"` (the review sent this task back). A rework caused by a
//!   prerequisite (`downstream`) and a failed attempt (crash, timeout, stop) do not count.
//! - Final tier: `max(1, base − reworks)`; gross `100 × final × multiplier / 100` (`gross_of`); `split`: the treasury takes
//!   `gross × TREASURY_PERCENT / 100` (20) rounded down, the member gets the rest.
//! - Multiplier: the one of the position the member holds when the entry is written (`pay_multiplier`,
//!   50–300%), 100 without a position. The entry keeps it (`pay_multiplier_pct`); a later change of
//!   the position never touches entries already written. Back pay uses the position held when it
//!   writes. It is no permission, so it applies whether or not positions are enforced; positions
//!   change coins, coins never change who works or reviews.
//! - Each salary records the percent it was paid with (`treasury_pct`); entries written before the
//!   change keep theirs (10). Back pay uses the percent in force when it writes.
//!
//! Exactly once: the ledger's `entry_key` is UNIQUE and an insert of an existing key is skipped
//! (sql/007_world.sql), so saving a merged run again, recovery merging it, and the start-up back
//! pay all end in the same single row. Nothing here is remembered in memory.

use std::collections::HashSet;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use super::MoneyState;
use super::events::{self, Appended};
use super::ledger::{self, Detail, NewEntry};
use super::milestones;
use crate::error::ApiResult;
use crate::orchestrator::complexity::{self, Level};
use crate::orchestrator::delivery;
use crate::{logging, util};

/// Pay of tier 1; tier 2 and 3 pay twice and three times as much.
pub const BASE_SALARY: i64 = 100;
/// The treasury's share of every salary, in percent (rounded down).
pub const TREASURY_PERCENT: i64 = 20;
/// The multiplier, in percent, of a member without a position.
pub const NO_MULTIPLIER: i64 = 100;
/// Characters of the task title kept on the entry.
const TITLE_CHARS: usize = 120;
/// Key prefix of the run snapshots in `app_settings` (`runs::run_key`).
const RUN_KEY_PREFIX: &str = "orchestration_run:";

/// What one salary pays: `gross = member + treasury`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Amounts {
    pub gross: i64,
    pub member: i64,
    pub treasury: i64,
}

/// Splits a salary of `gross` coins (never negative): the treasury takes `gross × percent / 100`
/// rounded down, the member gets the rest. Widened, so no `gross` overflows (`percent` is 0..=100;
/// the ledger's CHECK refuses any other).
pub fn split(gross: i64, percent: i64) -> Amounts {
    let treasury = (i128::from(gross) * i128::from(percent) / 100) as i64;
    Amounts { gross, member: gross - treasury, treasury }
}

/// What a salary of `final_tier` (1..=3) pays in all at `multiplier_pct` (50..=300), rounded down:
/// 50 to 900 coins. With `BASE_SALARY` 100 nothing is ever rounded away here.
pub fn gross_of(final_tier: i64, multiplier_pct: i64) -> i64 {
    BASE_SALARY * final_tier * multiplier_pct / 100
}

/// The amounts of a salary of `final_tier` (1..=3) without a multiplier.
#[cfg(test)]
pub fn amounts(final_tier: i64) -> Amounts {
    split(gross_of(final_tier, NO_MULTIPLIER), TREASURY_PERCENT)
}

/// The pay multiplier of `agent_id` now, in percent: the one of the position it holds (a member
/// holds at most one), or `NO_MULTIPLIER`. The member's row is the one the page shows and the limits
/// go by (`known::row`), however its id was written in it. Reads that one column of the organization
/// and nothing else, `enforced` neither.
fn pay_multiplier(conn: &Connection, agent_id: &str) -> ApiResult<i64> {
    let Some(row) = crate::org::known::stored_id(conn, agent_id)? else { return Ok(NO_MULTIPLIER) };
    Ok(conn
        .query_row(
            "SELECT p.pay_multiplier_pct FROM org_members m JOIN org_positions p ON p.id = m.position_id WHERE m.agent_id = ?",
            [row],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(NO_MULTIPLIER))
}

/// `max(1, base − reworks)`: a task that passed review always pays something.
pub fn final_tier(base_tier: i64, rework_count: i64) -> i64 {
    (base_tier - rework_count).max(1)
}

/// The base tier of a planned task, from its fixed text, the way the dispatcher rates it.
pub fn base_tier(task: &Value) -> i64 {
    let text = format!("{}\n{}", task["title"].as_str().unwrap_or_default(), task["executionSpec"].as_str().unwrap_or_default());
    let files = task["targetFiles"].as_array().map_or(0, Vec::len);
    let input = complexity::Input { text: &text, target_files_count: files, mode: Some("auto"), ..Default::default() };
    match complexity::assess(&input).level {
        Level::Low => 1,
        Level::Medium => 2,
        Level::High => 3,
    }
}

/// Reworks of `task_id` in the run's attempts.
pub fn rework_count(run: &Value, task_id: &str) -> i64 {
    delivery::attempts_of(run, task_id).iter().filter(|a| a["receipt"] == "NEEDS_REWORK" || a["rework"] == "direct").count() as i64
}

/// Called by `runs::save_run` after it stored the snapshot and its delivery event, whenever the
/// saved run's receipt (`delivery::project`) says `MERGED` — on every such save, so it must be
/// idempotent. Runs inside the caller's transaction (`conn` may be a `Transaction`). Never fails
/// the save: errors are rolled back to its own savepoint and logged, and `startup` pays later.
/// Until a start-up check has found the ledger sound (`super::money_state`) nothing is paid; the
/// check that finds it sound pays it. Salaries written here may reach milestones, which are
/// recorded in the same transaction.
pub fn on_merged(conn: &Connection, run_id: &str, snapshot: &Value, receipt: &Value) {
    if receipt["reason"] != "MERGED" {
        return;
    }
    let payroll = pay_merged(conn, run_id, snapshot, super::money_state());
    if !payroll.written.is_empty() {
        milestones::settle(conn, milestones::Moment::Payroll);
    }
}

/// Why a task of a merged run was not paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Its last attempt names no member.
    NoMember,
    /// Its member's id is outside the world's id rule (`validate::is_agent_id`): such a wallet
    /// could not be listed, spent or looked up, so neither share is paid.
    InvalidMemberId,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::NoMember => "no-member",
            SkipReason::InvalidMemberId => "invalid-member-id",
        }
    }
}

/// What one payroll did: the entries written (already noted for `LEDGER_APPENDED`) and the tasks
/// it did not pay, with the reason.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Payroll {
    pub written: Vec<Appended>,
    pub skipped: Vec<(String, SkipReason)>,
}

/// `on_merged` with the money state passed in. Each held-back run and each skipped task is
/// logged once per process, however often the run is saved or checked again.
pub(crate) fn pay_merged(conn: &Connection, run_id: &str, snapshot: &Value, money: MoneyState) -> Payroll {
    match money {
        MoneyState::Sound => {}
        MoneyState::Unchecked => {
            if first_hold_warning(money, run_id) {
                logging::info("WORLD", "小世界启动核对尚未完成，本次合入暂不发薪，核对完成后补发", json!({ "runId": run_id }));
            }
            return Payroll::default();
        }
        MoneyState::Corrupt => {
            if first_hold_warning(money, run_id) {
                logging::warn("WORLD", "小世界账本数据异常，本次合入暂不发薪，账本恢复后启动时补发", json!({ "runId": run_id }));
            }
            return Payroll::default();
        }
    }
    match pay_in_savepoint(conn, run_id, snapshot) {
        Ok(payroll) => {
            for entry in &payroll.written {
                events::note_appended(entry.id, &entry.entry_key);
            }
            for (task_id, reason) in &payroll.skipped {
                if first_skip_warning(run_id, task_id) {
                    logging::warn("WORLD", "任务未发薪", json!({ "runId": run_id, "taskId": task_id, "reason": reason.as_str() }));
                }
            }
            payroll
        }
        Err(error) => {
            logging::warn("WORLD", "发薪写账失败，已撤回本次发薪，下次启动时补发", json!({ "runId": run_id, "error": error.message }));
            Payroll::default()
        }
    }
}

/// Whether `key` is new to `seen` (and remember it). Kept in memory only.
fn first_time(seen: &Mutex<Option<HashSet<String>>>, key: String) -> bool {
    seen.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashSet::new).insert(key)
}

/// Whether this is the first time this process holds back `run_id`'s pay for this reason: a merged
/// run is saved again and again (settling, stage offers), and one line per run is enough.
fn first_hold_warning(money: MoneyState, run_id: &str) -> bool {
    static HELD: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    first_time(&HELD, format!("{money:?}\n{run_id}"))
}

/// Whether this is the first time this process skips `task_id` of `run_id` (saves of the run and
/// every start-up back pay meet the same task again).
fn first_skip_warning(run_id: &str, task_id: &str) -> bool {
    static SKIPPED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    first_time(&SKIPPED, format!("{run_id}\n{task_id}"))
}

/// `pay_run` inside `SAVEPOINT world_pay`: on any error everything it wrote is rolled back and the
/// caller's transaction goes on untouched. Outside a transaction the savepoint is one itself.
fn pay_in_savepoint(conn: &Connection, run_id: &str, snapshot: &Value) -> ApiResult<Payroll> {
    conn.execute_batch("SAVEPOINT world_pay")?;
    let result = pay_run(conn, run_id, snapshot).and_then(|payroll| {
        conn.execute_batch("RELEASE world_pay")?;
        Ok(payroll)
    });
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK TO world_pay; RELEASE world_pay");
    }
    result
}

/// When the run was merged: its first delivery event with phase `PUBLISHED`. `None` when no such
/// event exists (never published, or its session and with it the events were deleted).
///
/// Accepted limit (planner's ruling): `delivery_events` are deleted with their session. If a
/// merged run's payroll write failed and its session is deleted before the next start, the merge
/// time is gone and that salary is never back-paid. A salary already written stays: the ledger has
/// no link to sessions.
pub fn merged_at(conn: &Connection, run_id: &str) -> ApiResult<Option<i64>> {
    Ok(conn
        .query_row("SELECT min(recorded_at) FROM delivery_events WHERE run_id = ? AND phase = 'PUBLISHED'", [run_id], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .optional()?
        .flatten())
}

/// Writes the salary entries of a merged run that are not in the ledger yet, unless the run was
/// merged before payroll started (or when is unknown). The caller has checked that the run is
/// merged. Tasks whose member is missing or has an id outside the world's rule are skipped and
/// listed.
fn pay_run(conn: &Connection, run_id: &str, snapshot: &Value) -> ApiResult<Payroll> {
    let Some(started) = super::economy_started_at(conn)? else {
        return Ok(Payroll::default());
    };
    match merged_at(conn, run_id)? {
        Some(at) if at >= started => {}
        _ => return Ok(Payroll::default()),
    }
    let paid: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT entry_key FROM world_ledger WHERE run_id = ?")?;
        stmt.query_map([run_id], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    let session_id = snapshot["sessionId"].as_str().unwrap_or_default();
    let now = util::now_ms();
    let mut payroll = Payroll::default();
    for task in snapshot["tasks"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(task_id) = task["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let entry_key = format!("salary:{run_id}:{task_id}");
        if paid.contains(&entry_key) {
            continue;
        }
        let attempts = delivery::attempts_of(snapshot, task_id);
        let Some(agent_id) = attempts.last().and_then(|a| a["agentId"].as_str()).filter(|a| !a.is_empty()) else {
            payroll.skipped.push((task_id.to_string(), SkipReason::NoMember));
            continue;
        };
        if !super::validate::is_agent_id(agent_id) {
            payroll.skipped.push((task_id.to_string(), SkipReason::InvalidMemberId));
            continue;
        }
        let base = base_tier(task);
        let reworks = rework_count(snapshot, task_id);
        let tier = final_tier(base, reworks);
        let multiplier = pay_multiplier(conn, agent_id)?;
        let pay = split(gross_of(tier, multiplier), TREASURY_PERCENT);
        let title: String = task["title"].as_str().unwrap_or_default().chars().take(TITLE_CHARS).collect();
        let entry = NewEntry {
            entry_key,
            agent_id: Some(agent_id),
            gross: pay.gross,
            member_delta: pay.member,
            treasury_delta: pay.treasury,
            detail: Detail::Salary {
                run_id,
                task_id,
                session_id,
                task_title: &title,
                base_tier: base,
                rework_count: reworks,
                final_tier: tier,
                pay_multiplier_pct: multiplier,
                treasury_pct: TREASURY_PERCENT,
            },
            created_at: now,
        };
        if let Some(appended) = ledger::append(conn, &entry)? {
            payroll.written.push(appended);
        }
    }
    Ok(payroll)
}

/// Start-up: pays the merged runs whose salary entries are missing, for runs merged at or after
/// `economy_started_at` — the same function as `on_merged`, each run in its own savepoint so one
/// bad snapshot does not hold up the others. Runs in the start-up transaction; returns the number
/// of entries written.
pub fn back_pay(conn: &Connection, economy_started_at: i64) -> ApiResult<usize> {
    let runs: Vec<(String, String)> = {
        // Only runs with a PUBLISHED event at or after the start can be owed anything.
        let mut stmt = conn.prepare(
            "SELECT key, value_json FROM app_settings
             WHERE substr(key, 1, length(?1)) = ?1
               AND substr(key, length(?1) + 1) IN (SELECT run_id FROM delivery_events WHERE phase = 'PUBLISHED' AND recorded_at >= ?2)
             ORDER BY key",
        )?;
        stmt.query_map(rusqlite::params![RUN_KEY_PREFIX, economy_started_at], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let mut count = 0;
    for (key, raw) in runs {
        let run_id = &key[RUN_KEY_PREFIX.len()..];
        let Ok(snapshot) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !snapshot.is_object() || delivery::project(&snapshot)["reason"] != "MERGED" {
            continue;
        }
        count += pay_merged(conn, run_id, &snapshot, MoneyState::Sound).written.len();
    }
    Ok(count)
}

#[cfg(test)]
#[path = "payroll_landing_tests.rs"]
mod landing_tests;
#[cfg(test)]
#[path = "payroll_multiplier_tests.rs"]
mod multiplier_tests;
/// For the test in `org/` that goes from an import to the salary.
#[cfg(test)]
pub(crate) use tests::{LOW, attempt, merged, save, session, task};

#[cfg(test)]
mod tests {
    use rusqlite::TransactionBehavior;

    use super::*;
    use crate::orchestrator::runs;
    use crate::{repo, util};

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// Task texts rated low, medium and high by the complexity assessment.
    pub(crate) const LOW: (&str, &str, usize) = ("改个错字", "把说明里的一个错字改掉", 0);
    pub(super) const MEDIUM: (&str, &str, usize) = (
        "实现功能模块",
        "请在 src/feature.ts 与 docs/notes.md 中实现完整的功能模块并补充文档，拆分任务后交给成员实现，验证通过后合入。",
        2,
    );
    pub(super) const HIGH: (&str, &str, usize) =
        ("重构缓存层", "重构 the architecture of the cache layer and fix the deadlock in src/a.ts, src/b.ts and src/c.ts", 3);

    pub(crate) fn task(id: &str, (title, spec, files): (&str, &str, usize)) -> Value {
        let targets: Vec<String> = (0..files).map(|i| format!("src/f{i}.ts")).collect();
        json!({ "id": id, "title": title, "executionSpec": spec, "targetFiles": targets, "acceptanceCriteria": ["c1"] })
    }

    /// One attempt of `task`; `kind` is how it ended.
    pub(crate) fn attempt(task: &str, n: usize, agent: &str, kind: &str) -> Value {
        let mut a = json!({ "id": format!("{task}-{n}"), "taskId": task, "threadId": format!("thr_{task}"), "agentId": agent,
                            "exitedAt": 5, "exitCode": 0, "input": A, "dependencies": {} });
        match kind {
            "passed" => {
                a["receipt"] = json!("PASSED");
                a["after"] = json!(B);
            }
            "self" => a["receipt"] = json!("NEEDS_REWORK"),
            "failed" => {
                a["receipt"] = json!("FAILED");
                a["exitCode"] = json!(1);
            }
            "direct" | "downstream" => {
                a["receipt"] = json!("PASSED");
                a["after"] = json!(A);
                a["rework"] = json!(kind);
                a["invalidated"] = json!(true);
            }
            other => panic!("unknown attempt kind {other}"),
        }
        a
    }

    /// A snapshot `delivery::project` calls MERGED: every task's last attempt passed on its
    /// current thread, review passed on the candidate, published at the candidate.
    pub(crate) fn merged(session: &str, tasks: Vec<Value>, attempts: Vec<Value>) -> Value {
        let threads: serde_json::Map<String, Value> =
            tasks.iter().map(|t| (t["id"].as_str().unwrap().to_string(), json!(format!("thr_{}", t["id"].as_str().unwrap())))).collect();
        json!({
            "sessionId": session, "schemaVersion": 1, "phase": "PUBLISHED", "threadIds": [], "workspaceKey": "/w", "supervisorId": "claude",
            "originalSha": A, "candidateSha": B, "publishIntent": B,
            "policy": {"approvedVerificationChecksByWorkspace": {"/w": ["test"]}},
            "review": {"sha": B, "checks": ["test"], "passed": true, "reasons": ["ok"]},
            "tasks": tasks, "taskThreads": threads, "attempts": attempts,
        })
    }

    pub(super) fn one_task(text: (&str, &str, usize), kinds: &[&str], agent: &str) -> Value {
        let attempts = kinds.iter().enumerate().map(|(n, k)| attempt("core", n, agent, k)).collect();
        merged("", vec![task("core", text)], attempts)
    }

    pub(crate) fn session(conn: &Connection) -> String {
        repo::ensure_default_session(conn, "/w", "claude").unwrap()["id"].as_str().unwrap().to_string()
    }

    pub(super) fn with_session(mut run: Value, session: &str) -> Value {
        run["sessionId"] = json!(session);
        run
    }

    /// The milestone bonuses these tests meet: the first delivery, and the first of the hardest tier
    /// without a rework (`milestones.rs` has their own tests).
    pub(super) const FIRST: i64 = 200;
    pub(super) const FIRST_CLEAN: i64 = 300;

    /// Salary rows as (key, agent, gross, member, treasury, base, reworks, final).
    #[allow(clippy::type_complexity)]
    fn rows(conn: &Connection) -> Vec<(String, String, i64, i64, i64, i64, i64, i64)> {
        let mut stmt = conn
            .prepare("SELECT entry_key, agent_id, gross, member_delta, treasury_delta, base_tier, rework_count, final_tier FROM world_ledger WHERE kind = 'salary' ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// How many salaries the ledger has.
    pub(super) fn count(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM world_ledger WHERE kind = 'salary'", [], |r| r.get(0)).unwrap()
    }

    /// Saves through `runs::save_run`, the way every merging path does. Holds the corrupt-flag
    /// lock so the start-up test cannot flip the flag in between.
    pub(crate) fn save(conn: &Connection, run_id: &str, run: &Value) -> Value {
        let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        super::super::open_money_for_test();
        runs::save_run(conn, run_id, run).unwrap()
    }

    pub(super) fn back_pay_now(conn: &mut Connection) -> usize {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let started = super::super::economy_started_at(&tx).unwrap().unwrap();
        let paid = back_pay(&tx, started).unwrap();
        tx.commit().unwrap();
        paid
    }

    #[test]
    fn the_amounts_of_every_tier_add_up_to_gross() {
        // (final tier, gross, member, treasury), the table of the design.
        for (tier, gross, member, treasury) in [(1, 100, 80, 20), (2, 200, 160, 40), (3, 300, 240, 60)] {
            assert_eq!(amounts(tier), Amounts { gross, member, treasury }, "tier {tier}");
            assert_eq!(amounts(tier).member + amounts(tier).treasury, amounts(tier).gross);
        }
        // Every base tier against 0..=4 reworks: one tier less per rework, never below 1.
        let expected = [[1, 1, 1, 1, 1], [2, 1, 1, 1, 1], [3, 2, 1, 1, 1]];
        for base in 1..=3 {
            for reworks in 0..=4 {
                assert_eq!(final_tier(base, reworks), expected[base as usize - 1][reworks as usize], "base {base}, reworks {reworks}");
            }
        }
    }

    #[test]
    fn the_base_tier_is_the_dispatchers_rating_of_the_task_text() {
        assert_eq!(base_tier(&task("a", LOW)), 1);
        assert_eq!(base_tier(&task("a", MEDIUM)), 2);
        assert_eq!(base_tier(&task("a", HIGH)), 3);
        // The thinking level the user picked on the plan card plays no part.
        let mut locked = task("a", LOW);
        locked["thinkingLevel"] = json!("high");
        locked["mode"] = json!("high");
        assert_eq!(base_tier(&locked), 1);
    }

    #[test]
    fn reworks_count_own_checks_and_direct_review_returns_only() {
        let run = one_task(LOW, &["self", "direct", "downstream", "failed", "self", "passed"], "codex");
        assert_eq!(rework_count(&run, "core"), 3);
        assert_eq!(rework_count(&run, "other"), 0);
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn each_case_of_the_design_table_pays_what_it_says() {
        let mut conn = util::test_conn("world-payroll-table");
        let session = session(&conn);
        // (text, attempts, base, reworks, final, gross, treasury, member)
        let cases: [((&str, &str, usize), &[&str], i64, i64, i64, i64, i64, i64); 6] = [
            (HIGH, &["passed"], 3, 0, 3, 300, 60, 240),
            (HIGH, &["self", "passed"], 3, 1, 2, 200, 40, 160),
            (MEDIUM, &["direct", "self", "passed"], 2, 2, 1, 100, 20, 80),
            (LOW, &["self", "self", "direct", "passed"], 1, 3, 1, 100, 20, 80),
            (HIGH, &["downstream", "passed"], 3, 0, 3, 300, 60, 240),
            (MEDIUM, &["failed", "passed"], 2, 0, 2, 200, 40, 160),
        ];
        for (i, (text, kinds, base, reworks, tier, gross, treasury, member)) in cases.into_iter().enumerate() {
            let run_id = format!("run_{i}");
            let run = with_session(one_task(text, kinds, "codex"), &session);
            assert_eq!(delivery::project(&run)["reason"], "MERGED", "case {i}");
            save(&conn, &run_id, &run);
            let last = rows(&conn).pop().unwrap();
            assert_eq!(
                last,
                (format!("salary:{run_id}:core"), "codex".to_string(), gross, member, treasury, base, reworks, tier),
                "case {i}"
            );
        }
        assert_eq!(count(&conn), 6);
        assert_eq!(back_pay_now(&mut conn), 0, "nothing left to pay");
    }

    #[test]
    fn a_three_task_run_pays_each_task_once_with_twenty_percent_to_the_treasury() {
        let conn = util::test_conn("world-payroll-run");
        let session = session(&conn);
        let tasks = vec![task("high", HIGH), task("medium", MEDIUM), task("low", LOW)];
        let attempts = vec![
            attempt("high", 0, "codex", "passed"),
            attempt("medium", 0, "gemini", "passed"),
            // Reassigned after a rework: the member who delivered last is paid.
            attempt("low", 0, "codex", "self"),
            attempt("low", 1, "claude", "passed"),
        ];
        let run = merged(&session, tasks, attempts);
        save(&conn, "run_three", &run);
        assert_eq!(
            ledger::balances(&conn).unwrap(),
            json!({ "treasury": 120 + FIRST + FIRST_CLEAN, "members": { "codex": 240, "gemini": 160, "claude": 80 } })
        );
        let entries = ledger::page(&conn, &ledger::LedgerQuery::default()).unwrap();
        let salary = &entries["entries"].as_array().unwrap().iter().find(|e| e["kind"] == "salary").unwrap()["salary"];
        assert_eq!(salary["sessionId"], session.as_str());
        assert_eq!((salary["taskId"].as_str(), salary["taskTitle"].as_str()), (Some("low"), Some(LOW.0)));
        let sum: i64 = rows(&conn).iter().map(|r| r.2).sum();
        assert_eq!(sum, 600);
        assert!(rows(&conn).iter().all(|r| r.3 + r.4 == r.2 && r.4 == r.2 * TREASURY_PERCENT / 100));
    }

    #[test]
    fn saving_a_merged_run_again_pays_nothing_more() {
        let mut conn = util::test_conn("world-payroll-again");
        let session = session(&conn);
        let run = with_session(one_task(HIGH, &["passed"], "codex"), &session);
        let first = save(&conn, "run_x", &run);
        let after_first = ledger::balances(&conn).unwrap();
        // Every later save has a new revision; recovery saves the same run again too.
        for _ in 0..3 {
            save(&conn, "run_x", &run);
        }
        let mut settled = run.clone();
        settled["settled"] = json!(true);
        let last = save(&conn, "run_x", &settled);
        assert!(last["revision"].as_i64() > first["revision"].as_i64());
        assert_eq!(count(&conn), 1);
        assert_eq!(ledger::balances(&conn).unwrap(), after_first);
        // Calling the payroll directly, as often as anyone likes, changes nothing either.
        assert!(pay_merged(&conn, "run_x", &last, MoneyState::Sound).written.is_empty());
        on_merged(&conn, "run_x", &last, &json!({ "reason": "MERGED" }));
        assert_eq!(back_pay_now(&mut conn), 0);
        assert_eq!(count(&conn), 1);
        assert_eq!(ledger::balances(&conn).unwrap(), after_first);
    }

    #[test]
    fn runs_that_are_not_merged_pay_nothing() {
        let mut conn = util::test_conn("world-payroll-unmerged");
        let session = session(&conn);
        let base = with_session(one_task(HIGH, &["passed"], "codex"), &session);
        let mut blocked = base.clone();
        blocked["phase"] = json!("BLOCKED");
        let mut reviewed = base.clone();
        reviewed["phase"] = json!("REVIEWED");
        let mut interrupted = base.clone();
        interrupted["phase"] = json!("INTERRUPTED");
        interrupted["interruptedPhase"] = json!("PUBLISHING");
        let mut cancelled = base.clone();
        cancelled["cancelled"] = json!(true);
        let mut ended = base.clone();
        ended["phase"] = json!("ENDED");
        let mut no_changes = base.clone();
        no_changes["phase"] = json!("NO_CHANGES");
        no_changes["candidateSha"] = json!(A);
        no_changes["attempts"][0]["after"] = json!(A);
        let mut unpublished = base.clone();
        unpublished["publishIntent"] = Value::Null;
        for (name, run) in [
            ("blocked", blocked),
            ("reviewed", reviewed),
            ("interrupted", interrupted),
            ("cancelled", cancelled),
            ("ended", ended),
            ("no_changes", no_changes),
            ("unpublished", unpublished),
        ] {
            assert_ne!(delivery::project(&run)["reason"], "MERGED", "{name}");
            save(&conn, &format!("run_{name}"), &run);
            assert_eq!(count(&conn), 0, "{name}");
        }
        assert_eq!(back_pay_now(&mut conn), 0);
        assert_eq!(count(&conn), 0);
    }

    #[test]
    fn runs_merged_before_the_economy_started_are_never_paid() {
        let mut conn = util::test_conn("world-payroll-old");
        let session = session(&conn);
        let started = super::super::economy_started_at(&conn).unwrap().unwrap();
        let run = with_session(one_task(HIGH, &["passed"], "codex"), &session);
        // A run published before the upgrade: its PUBLISHED event is older than the economy.
        repo::write_setting(
            &conn,
            "orchestration_run:run_old",
            &json!({ "runId": "run_old", "sessionId": session, "revision": 4, "schemaVersion": 1 }),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO delivery_events (run_id, revision, session_id, phase, candidate, reason, checked_json, recorded_at)
             VALUES ('run_old', 4, ?, 'PUBLISHED', ?, 'MERGED', '[]', ?)",
            rusqlite::params![session, B, started - 1],
        )
        .unwrap();
        // Saved again after the upgrade (for example when recovery settles it): still not paid.
        save(&conn, "run_old", &run);
        assert_eq!(count(&conn), 0);
        assert_eq!(back_pay_now(&mut conn), 0);
        // The same run published exactly at the start is paid.
        save(&conn, "run_new", &run);
        assert_eq!(count(&conn), 1);
        // A merged snapshot without any PUBLISHED event (its session is gone) is not paid either.
        repo::write_setting(&conn, "orchestration_run:run_orphan", &with_session(run.clone(), "gone")).unwrap();
        assert!(pay_merged(&conn, "run_orphan", &run, MoneyState::Sound).written.is_empty());
        assert_eq!(back_pay_now(&mut conn), 0);
        assert_eq!(count(&conn), 1);
        assert_eq!(merged_at(&conn, "run_old").unwrap(), Some(started - 1));
        assert_eq!(merged_at(&conn, "run_orphan").unwrap(), None);
    }

    #[test]
    fn a_corrupt_ledger_pays_nothing_now_and_the_next_healthy_start_pays_it() {
        let mut conn = util::test_conn("world-payroll-corrupt");
        let session = session(&conn);
        let run = with_session(one_task(MEDIUM, &["passed"], "codex"), &session);
        {
            let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
            super::super::open_money_for_test();
            runs::save_run(&conn, "run_c", &run).unwrap();
        }
        // Undo the payment the healthy save made, so that the run is merged and unpaid again
        // (only a test may do this: the ledger refuses DELETE).
        conn.execute_batch("DROP TRIGGER world_ledger_no_delete; DELETE FROM world_ledger; DELETE FROM world_balances;").unwrap();
        let saved = runs::get_run(&conn, "run_c").unwrap().unwrap();
        assert!(
            pay_merged(&conn, "run_c", &saved, MoneyState::Corrupt).written.is_empty(),
            "nothing is written while the ledger is corrupt"
        );
        assert!(pay_merged(&conn, "run_c", &saved, MoneyState::Corrupt).written.is_empty());
        // Before any check has run to the end the same run is held as well, and said so differently.
        assert!(pay_merged(&conn, "run_c", &saved, MoneyState::Unchecked).written.is_empty());
        assert!(!first_hold_warning(MoneyState::Unchecked, "run_c"), "the unchecked hold was logged once");
        assert_eq!(count(&conn), 0);
        // One warning per run: the two calls above used up run_c's.
        assert!(!first_hold_warning(MoneyState::Corrupt, "run_c"));
        assert!(first_hold_warning(MoneyState::Corrupt, "run_c_other") && !first_hold_warning(MoneyState::Corrupt, "run_c_other"));
        assert_eq!(count(&conn), 0);
        assert_eq!(back_pay_now(&mut conn), 1, "a healthy start pays what was held back");
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 40, "members": { "codex": 160 } }));
    }

    #[test]
    fn a_failed_payroll_rolls_back_to_its_savepoint_and_the_save_still_commits() {
        let mut conn = util::test_conn("world-payroll-savepoint");
        let session = session(&conn);
        let run = merged(
            &session,
            vec![task("a", HIGH), task("b", LOW)],
            vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "codex", "passed")],
        );
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_b BEFORE INSERT ON world_ledger WHEN NEW.task_id = 'b' BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        let saved = save(&tx, "run_sp", &run);
        assert_eq!(saved["phase"], "PUBLISHED");
        let thread_tx: i64 = tx.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap();
        assert_eq!(thread_tx, 0, "task a's entry was rolled back with task b's");
        tx.commit().unwrap();
        assert!(runs::get_run(&conn, "run_sp").unwrap().is_some(), "the run itself was saved");
        assert_eq!(count(&conn), 0);
        assert_eq!(ledger::stored_balances(&conn).unwrap().len(), 0);

        conn.execute_batch("DROP TRIGGER temp.fail_b;").unwrap();
        assert_eq!(back_pay_now(&mut conn), 2, "the next start pays both");
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 80, "members": { "codex": 320 } }));
        assert_eq!(back_pay_now(&mut conn), 0);
    }

    #[test]
    fn a_member_whose_id_breaks_the_world_rule_is_not_paid_at_all() {
        let conn = util::test_conn("world-payroll-badid");
        let session = session(&conn);
        // A custom member may carry any id a client chose; the world addresses members only by
        // [A-Za-z0-9._:@-]{1,128}, so such a wallet could be neither spent nor listed.
        let run = merged(
            &session,
            vec![task("a", HIGH), task("b", LOW)],
            vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "my agent/代码", "passed")],
        );
        save(&conn, "run_bad", &run);
        assert_eq!(rows(&conn).into_iter().map(|r| r.0).collect::<Vec<_>>(), vec!["salary:run_bad:a".to_string()]);
        assert_eq!(
            ledger::balances(&conn).unwrap(),
            json!({ "treasury": 60 + FIRST + FIRST_CLEAN, "members": { "codex": 240 } }),
            "no member share, no treasury share"
        );
        // The payroll's own result names the task and why (and so does the log).
        let saved = runs::get_run(&conn, "run_bad").unwrap().unwrap();
        let again = pay_merged(&conn, "run_bad", &saved, MoneyState::Sound);
        assert!(!first_skip_warning("run_bad", "b"), "the skip was logged once already, by the first save");
        assert!(first_skip_warning("run_bad", "other-task"));
        assert_eq!(again, Payroll { written: vec![], skipped: vec![("b".into(), SkipReason::InvalidMemberId)] });
    }

    #[test]
    fn a_task_without_a_member_is_skipped_and_the_others_are_paid() {
        let conn = util::test_conn("world-payroll-nomember");
        let session = session(&conn);
        let run = merged(
            &session,
            vec![task("a", HIGH), task("b", LOW)],
            vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "", "passed")],
        );
        assert_eq!(delivery::project(&run)["reason"], "MERGED");
        let written = pay_merged(&conn, "run_nm", &run, MoneyState::Sound).written;
        // Without a delivery event the run is not paid at all; record one like save_run does.
        assert!(written.is_empty());
        save(&conn, "run_nm", &run);
        assert_eq!(rows(&conn).into_iter().map(|r| r.0).collect::<Vec<_>>(), vec!["salary:run_nm:a".to_string()]);
        let saved = runs::get_run(&conn, "run_nm").unwrap().unwrap();
        assert_eq!(pay_merged(&conn, "run_nm", &saved, MoneyState::Sound).skipped, vec![("b".to_string(), SkipReason::NoMember)]);
    }

    #[test]
    fn payroll_notes_its_entries_for_the_event_only_when_they_are_written() {
        let mut conn = util::test_conn("world-payroll-notes");
        let session = session(&conn);
        let _ = events::take_pending();
        let run = merged(
            &session,
            vec![task("a", HIGH), task("b", LOW)],
            vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "claude", "passed")],
        );

        // Rolled back: the notes lead to no event.
        let tx = conn.transaction().unwrap();
        save(&tx, "run_ev", &run);
        let notes = events::take_pending();
        assert_eq!(notes.len(), 2 + 2, "two salaries, two bonuses");
        tx.rollback().unwrap();
        assert_eq!(ledger::appended_event(&conn, &notes).unwrap(), None);

        // Committed: one event with both salaries and the balances after them.
        let tx = conn.transaction().unwrap();
        save(&tx, "run_ev", &run);
        let notes = events::take_pending();
        tx.commit().unwrap();
        let event = ledger::appended_event(&conn, &notes).unwrap().unwrap();
        assert_eq!(event["type"], "LEDGER_APPENDED");
        let keys: Vec<&str> = event["entries"].as_array().unwrap().iter().filter_map(|e| e["salary"]["taskId"].as_str()).collect();
        assert_eq!(keys, vec!["a", "b"]);
        assert_eq!(event["entries"].as_array().unwrap().len(), 4);
        assert_eq!(event["entries"][0]["salary"]["finalTier"], 3);
        assert_eq!(event["balances"], json!({ "treasury": 80 + FIRST + FIRST_CLEAN, "members": { "codex": 240, "claude": 80 } }));
        assert!(event.get("acquired").is_none());

        // Saved again: nothing written, nothing noted.
        save(&conn, "run_ev", &run);
        assert!(events::take_pending().is_empty());
    }

    /// A merged run stored the way `save_run` leaves it, without the payroll having run: the
    /// kernel was killed (or the payroll's savepoint failed) after the snapshot was written.
    pub(super) fn store_merged_unpaid(conn: &mut Connection, run_id: &str, run: &Value) {
        let tx = conn.transaction().unwrap();
        let mut snapshot = run.clone();
        snapshot["runId"] = json!(run_id);
        snapshot["revision"] = json!(7);
        snapshot["schemaVersion"] = json!(1);
        repo::write_setting(&tx, &format!("orchestration_run:{run_id}"), &snapshot).unwrap();
        tx.execute(
            "INSERT INTO delivery_events (run_id, revision, session_id, phase, candidate, reason, checked_json, recorded_at)
             VALUES (?, 7, ?, 'PUBLISHED', ?, 'MERGED', '[\"test\"]', ?)",
            rusqlite::params![run_id, snapshot["sessionId"].as_str().unwrap(), B, util::now_ms()],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn a_kernel_killed_between_merge_and_salary_pays_exactly_once_after_restart() {
        let dir = util::test_dir("world-payroll-crash");
        let run = |session: &str| {
            merged(
                session,
                vec![task("a", HIGH), task("b", MEDIUM)],
                vec![attempt("a", 0, "codex", "passed"), attempt("b", 0, "codex", "passed")],
            )
        };
        {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            let session = session(&conn);
            store_merged_unpaid(&mut conn, "run_k", &run(&session));
            assert_eq!(count(&conn), 0);
        } // the process is gone
        {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            assert_eq!(back_pay_now(&mut conn), 2, "the restart pays the merged run");
            assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 100, "members": { "codex": 400 } }));
        }
        {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            assert_eq!(back_pay_now(&mut conn), 0, "a second restart pays nothing more");
            assert_eq!(count(&conn), 2);
            assert_eq!(ledger::reconcile(&conn).unwrap(), ledger::Reconciled::Consistent);
        }
    }

    #[test]
    fn a_start_pays_missed_salaries_first_and_then_finds_the_milestones_they_reach() {
        let _flag = crate::world::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut conn = util::test_conn("world-payroll-start-order");
        let session = session(&conn);
        let run = merged(&session, vec![task("a", LOW)], vec![attempt("a", 0, "codex", "passed")]);
        store_merged_unpaid(&mut conn, "run_o", &run);
        assert_eq!(crate::world::startup(&mut conn).unwrap().back_paid, 1);
        let entries: Vec<(String, i64)> = conn
            .prepare("SELECT kind, gross FROM world_ledger ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(entries, [("salary".to_string(), 100), ("bonus".to_string(), FIRST)], "one start does both");
    }

    #[test]
    fn a_kernel_killed_after_the_salary_was_written_does_not_pay_again() {
        let dir = util::test_dir("world-payroll-crash-paid");
        {
            let conn = crate::db::open_database(&dir).unwrap().conn;
            let session = session(&conn);
            save(&conn, "run_p", &with_session(one_task(HIGH, &["passed"], "codex"), &session));
            assert_eq!(count(&conn), 1);
        }
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(back_pay_now(&mut conn), 0);
        assert_eq!(count(&conn), 1);
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 60 + FIRST + FIRST_CLEAN, "members": { "codex": 240 } }));
    }

    #[test]
    fn a_kernel_killed_inside_the_merging_transaction_leaves_neither_run_nor_salary() {
        let dir = util::test_dir("world-payroll-crash-mid");
        let session;
        {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            session = self::session(&conn);
            let tx = conn.transaction().unwrap();
            save(&tx, "run_m", &with_session(one_task(LOW, &["passed"], "codex"), &session));
            assert_eq!(tx.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get::<_, i64>(0)).unwrap(), 1 + 1);
            // Dropped without commit: what a kill before COMMIT leaves.
            std::mem::forget(tx);
        }
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert!(runs::get_run(&conn, "run_m").unwrap().is_none());
        assert_eq!(conn.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "no bonus either");
        assert_eq!(count(&conn), 0);
        assert_eq!(back_pay_now(&mut conn), 0);
        // Merging it again pays it once.
        save(&conn, "run_m", &with_session(one_task(LOW, &["passed"], "codex"), &session));
        assert_eq!(count(&conn), 1);
        assert_eq!(back_pay_now(&mut conn), 0);
    }

    /// xorshift64*: a fixed-seed generator, so a failure names its seed and step.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Random payrolls — new runs, saves of runs already paid, runs whose payroll was lost,
    /// tampered balances, restarts — and after every step the ledger's invariants hold and the
    /// ledger equals a model computed apart from the payroll code.
    #[test]
    fn random_payrolls_keep_the_ledger_and_balances_consistent() {
        for seed in [0x5eed_0001_u64, 0x0bad_cafe, 0x1234_5678_9abc_def0] {
            let dir = util::test_dir("world-payroll-property");
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            let session = session(&conn);
            let mut rng = Rng(seed);
            let agents = ["codex", "claude", "gemini", "kimi"];
            let texts = [(LOW, 1), (MEDIUM, 2), (HIGH, 3)];
            let kinds_pool = ["self", "direct", "downstream", "failed"];
            // Model: entry key -> (agent, gross); runs saved so far.
            let mut model: std::collections::BTreeMap<String, (String, i64)> = Default::default();
            let mut saved_runs: Vec<(String, Value)> = Vec::new();
            let mut lost: Vec<(String, Value)> = Vec::new();
            // What the milestones reached so far paid: looked at whenever a save paid salaries.
            let mut bonuses = 0;
            let mut last_ids: Vec<i64> = Vec::new();
            let mut last_rows = Vec::new();
            for step in 0..400 {
                let at = format!("seed {seed:#x}, step {step}");
                match rng.below(10) {
                    0..=4 => {
                        // A new merged run of 1..=3 tasks.
                        let run_id = format!("run_{step}");
                        let mut tasks = Vec::new();
                        let mut attempts = Vec::new();
                        let mut owed = Vec::new();
                        for t in 0..=rng.below(3) {
                            let id = format!("t{t}");
                            let (text, base) = texts[rng.below(3) as usize];
                            tasks.push(task(&id, text));
                            let mut reworks = 0;
                            for n in 0..rng.below(4) {
                                let kind = kinds_pool[rng.below(4) as usize];
                                if kind == "self" || kind == "direct" {
                                    reworks += 1;
                                }
                                attempts.push(attempt(&id, n as usize, agents[rng.below(4) as usize], kind));
                            }
                            let agent = agents[rng.below(4) as usize];
                            attempts.push(attempt(&id, 9, agent, "passed"));
                            let gross = 100 * (base - reworks).max(1);
                            owed.push((format!("salary:{run_id}:{id}"), (agent.to_string(), gross)));
                        }
                        let run = merged(&session, tasks, attempts);
                        if rng.below(4) == 0 {
                            store_merged_unpaid(&mut conn, &run_id, &run);
                            lost.push((run_id, run));
                        } else {
                            save(&conn, &run_id, &run);
                            saved_runs.push((run_id, run));
                            let paid = self::rows(&conn);
                            let clean = paid.iter().filter(|r| r.5 == 3 && r.6 == 0).count();
                            let steps = [(1, 200), (10, 400), (50, 800), (100, 1500), (250, 2500), (500, 4000)];
                            bonuses = steps.iter().filter(|(n, _)| paid.len() >= *n).map(|(_, coins)| coins).sum::<i64>()
                                + [(1, 300), (25, 1000)].iter().filter(|(n, _)| clean >= *n).map(|(_, coins)| coins).sum::<i64>();
                        }
                        model.extend(owed);
                    }
                    5 | 6 if !saved_runs.is_empty() => {
                        // Saved again (a new revision): never paid twice.
                        let (run_id, run) = saved_runs[rng.below(saved_runs.len() as u64) as usize].clone();
                        save(&conn, &run_id, &run);
                    }
                    7 => {
                        // Someone edits the balances; the start-up check rebuilds them.
                        conn.execute("UPDATE world_balances SET balance = balance + 7", []).unwrap();
                        let rebuilt = ledger::reconcile(&conn).unwrap();
                        assert!(matches!(rebuilt, ledger::Reconciled::Rebuilt { .. } | ledger::Reconciled::Consistent), "{at}");
                    }
                    _ => {
                        // Restart: reopen the file and run the start-up payroll.
                        drop(conn);
                        conn = crate::db::open_database(&dir).unwrap().conn;
                        back_pay_now(&mut conn);
                        saved_runs.append(&mut lost);
                    }
                }
                // Only lost runs may still be owed; everything else is in the ledger exactly once.
                let lost_keys: HashSet<String> = lost
                    .iter()
                    .flat_map(|(id, run)| {
                        run["tasks"].as_array().unwrap().iter().map(move |t| format!("salary:{id}:{}", t["id"].as_str().unwrap()))
                    })
                    .collect();
                let rows = rows(&conn);
                let keys: Vec<&String> = rows.iter().map(|r| &r.0).collect();
                let distinct: HashSet<&String> = keys.iter().copied().collect();
                assert_eq!(distinct.len(), keys.len(), "{at}: one entry per key");
                let expected: Vec<(&String, &(String, i64))> = model.iter().filter(|(k, _)| !lost_keys.contains(*k)).collect();
                assert_eq!(rows.len(), expected.len(), "{at}");
                for row in &rows {
                    let (agent, gross) = &model[&row.0];
                    assert_eq!((&row.1, row.2), (agent, *gross), "{at}: {}", row.0);
                    let treasury = row.2 * TREASURY_PERCENT / 100;
                    assert_eq!((row.4, row.3), (treasury, row.2 - treasury), "{at}: 20% to the treasury");
                }
                // Append-only with growing ids: the earlier rows are unchanged and every new id is
                // above every earlier one.
                let ids: Vec<i64> = {
                    let mut stmt = conn.prepare("SELECT id FROM world_ledger ORDER BY id").unwrap();
                    stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
                };
                assert!(ids.starts_with(&last_ids) && rows.starts_with(&last_rows), "{at}: earlier entries unchanged, new ids above them");
                last_ids = ids;
                last_rows = rows.clone();
                // Balances equal the ledger's sums (a tamper step rebuilt them above).
                let stored = ledger::stored_balances(&conn).unwrap();
                assert_eq!(stored, ledger::ledger_balances(&conn).unwrap(), "{at}");
                assert!(stored.values().all(|b| *b >= 0), "{at}: no negative balance");
                let mut by_agent: std::collections::BTreeMap<String, i64> = Default::default();
                let mut treasury = bonuses;
                for row in &rows {
                    *by_agent.entry(format!("member:{}", row.1)).or_default() += row.3;
                    treasury += row.4;
                }
                if !rows.is_empty() {
                    by_agent.insert("treasury".into(), treasury);
                }
                assert_eq!(ledger::ledger_balances(&conn).unwrap(), by_agent, "{at}");
                assert_eq!(ledger::reconcile(&conn).unwrap(), ledger::Reconciled::Consistent, "{at}: a rebuild changes nothing");
            }
        }
    }

    #[test]
    fn the_treasury_takes_twenty_percent_rounded_down() {
        assert_eq!(TREASURY_PERCENT, 20);
        assert_eq!(amounts(1), Amounts { gross: 100, member: 80, treasury: 20 });
        assert_eq!(amounts(2), Amounts { gross: 200, member: 160, treasury: 40 });
        assert_eq!(amounts(3), Amounts { gross: 300, member: 240, treasury: 60 });
    }

    #[test]
    fn a_gross_that_is_not_a_multiple_of_five_rounds_the_treasury_down() {
        // (gross, percent, member, treasury): the treasury's share is rounded down, the member gets the rest.
        for (gross, percent, member, treasury) in [
            (0, 20, 0, 0),
            (1, 20, 1, 0),
            (4, 20, 4, 0),
            (6, 20, 5, 1),
            (9, 20, 8, 1),
            (51, 20, 41, 10),
            (99, 20, 80, 19),
            (101, 20, 81, 20),
            (149, 20, 120, 29),
            (7, 10, 7, 0),
            (19, 10, 18, 1),
            (300, 20, 240, 60),
        ] {
            assert_eq!(split(gross, percent), Amounts { gross, member, treasury }, "{gross} at {percent}%");
        }
    }

    #[test]
    fn every_new_salary_records_the_share_it_was_paid_with() {
        let conn = util::test_conn("world-payroll-pct");
        let session = session(&conn);
        let tasks = vec![task("high", HIGH), task("medium", MEDIUM), task("low", LOW)];
        let attempts =
            vec![attempt("high", 0, "codex", "passed"), attempt("medium", 0, "gemini", "passed"), attempt("low", 0, "claude", "passed")];
        save(&conn, "run_pct", &merged(&session, tasks, attempts));
        let mut stmt = conn
            .prepare("SELECT gross, member_delta, treasury_delta, treasury_pct FROM world_ledger WHERE kind = 'salary' ORDER BY id")
            .unwrap();
        let paid: Vec<(i64, i64, i64, i64)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(paid.len(), 3);
        for (gross, member_delta, treasury_delta, treasury_pct) in paid {
            assert_eq!(treasury_pct, 20);
            assert_eq!(treasury_delta, gross * 20 / 100);
            assert_eq!(member_delta, gross - treasury_delta);
        }
    }

    #[test]
    fn salaries_paid_before_the_change_keep_their_ten_percent() {
        let conn = util::test_conn("world-payroll-old-ten");
        let session = session(&conn);
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES ('salary:old:t1', 'salary', 'codex', 300, 270, 30, 'old', 't1', 3, 0, 3, 1, 10)",
            [],
        )
        .unwrap();
        let snapshot_old_row = || -> String {
            conn.query_row(
                "SELECT quote(id) || ',' || quote(entry_key) || ',' || quote(kind) || ',' || quote(agent_id) || ',' ||
                        quote(gross) || ',' || quote(member_delta) || ',' || quote(treasury_delta) || ',' || quote(run_id) || ',' ||
                        quote(task_id) || ',' || quote(session_id) || ',' || quote(task_title) || ',' || quote(base_tier) || ',' ||
                        quote(rework_count) || ',' || quote(final_tier) || ',' || quote(item_id) || ',' || quote(request_json) || ',' ||
                        quote(created_at) || ',' || quote(pay_multiplier_pct) || ',' || quote(treasury_pct) || ',' || quote(milestone_id)
                 FROM world_ledger WHERE entry_key = 'salary:old:t1'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let before = snapshot_old_row();

        save(&conn, "run_new_20", &with_session(one_task(HIGH, &["passed"], "codex"), &session));

        assert_eq!(snapshot_old_row(), before, "the old salary row is unchanged column by column");
        let old_pct: i64 =
            conn.query_row("SELECT treasury_pct FROM world_ledger WHERE entry_key = 'salary:old:t1'", [], |r| r.get(0)).unwrap();
        assert_eq!(old_pct, 10);
        let new_pct: i64 =
            conn.query_row("SELECT treasury_pct FROM world_ledger WHERE entry_key = 'salary:run_new_20:core'", [], |r| r.get(0)).unwrap();
        assert_eq!(new_pct, 20);
        assert_eq!(
            ledger::balances(&conn).unwrap(),
            json!({ "treasury": 30 + 60 + FIRST + FIRST_CLEAN, "members": { "codex": 270 + 240 } })
        );
    }

    #[test]
    fn back_pay_records_the_share_in_force_when_it_writes() {
        let mut conn = util::test_conn("world-payroll-backpay-pct");
        let session = session(&conn);
        let run = merged(
            &session,
            vec![task("high", HIGH), task("medium", MEDIUM), task("low", LOW)],
            vec![attempt("high", 0, "codex", "passed"), attempt("medium", 0, "gemini", "passed"), attempt("low", 0, "claude", "passed")],
        );
        store_merged_unpaid(&mut conn, "run_bp_20", &run);
        assert_eq!(count(&conn), 0);

        assert_eq!(back_pay_now(&mut conn), 3);

        let mut stmt = conn
            .prepare("SELECT gross, member_delta, treasury_delta, treasury_pct FROM world_ledger WHERE kind = 'salary' ORDER BY id")
            .unwrap();
        let paid: Vec<(i64, i64, i64, i64)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(paid.len(), 3);
        for (gross, member_delta, treasury_delta, treasury_pct) in paid {
            assert_eq!(treasury_pct, 20);
            assert_eq!(treasury_delta, gross * 20 / 100);
            assert_eq!(member_delta, gross - treasury_delta);
        }
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 120, "members": { "codex": 240, "gemini": 160, "claude": 80 } }));
    }
}
