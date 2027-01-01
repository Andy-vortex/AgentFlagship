//! Thread rows and managed-run snapshots in the database (`createThread`, `updateThread`,
//! `getManagedRun`, `saveManagedRun`, `recoverManagedRuns`, the recovery claims of
//! queries-runs.ts and repository.ts). Every function takes the connection of one `Db::call`, so a
//! caller can put several of them in one transaction.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use super::batch_review::MERGE_LEFT;
use super::git_run::Found;
use super::take_back::{CARD_BEFORE, never_began, put_back};
use super::text::js_tail;
use super::{carry_on, delivery};
use crate::error::{ApiError, ApiResult};
use crate::local::publish::is_over;
use crate::{repo, util};

/// `MAX_PERSISTED_LOG_SNAPSHOT_CHARS`.
pub const LOG_SNAPSHOT_CHARS: usize = 16_000;

pub(super) fn run_key(run_id: &str) -> String {
    format!("orchestration_run:{run_id}")
}

pub fn get_thread(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    Ok(conn.query_row("SELECT * FROM thread_nodes WHERE id = ?", [id], |row| Ok(repo::map_thread(row))).optional()?)
}

fn json_text(v: &Value) -> String {
    if v.is_null() { "[]".into() } else { v.to_string() }
}

/// `createThread`. `input` holds the ThreadNode fields without `createdAt`/`updatedAt`.
pub fn create_thread(conn: &Connection, input: &Value) -> ApiResult<Value> {
    let now = util::now_ms();
    let id = input["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("thr_{}", util::uuid_prefix(8)));
    let log = js_tail(input["logSnapshot"].as_str().unwrap_or_default(), LOG_SNAPSHOT_CHARS).to_string();
    let receipt = input.get("receipt").filter(|r| !r.is_null()).map(Value::to_string);
    conn.execute(
        "INSERT INTO thread_nodes (
            id, session_id, agent_id, agent_name, title, status, progress,
            execution_spec, target_files_json, attachments_json, latest_line,
            log_snapshot, receipt_json, attempt, max_attempts, rework_reason,
            worktree_path, created_at, updated_at
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id,
            input["sessionId"].as_str().unwrap_or_default(),
            input["agentId"].as_str().unwrap_or_default(),
            input["agentName"].as_str().unwrap_or_default(),
            input["title"].as_str().unwrap_or_default(),
            input["status"].as_str().unwrap_or("PENDING"),
            input["progress"].as_f64().unwrap_or(0.0),
            input["executionSpec"].as_str().unwrap_or_default(),
            json_text(&input["targetFiles"]),
            json_text(&input["attachments"]),
            input["latestLine"].as_str().unwrap_or_default(),
            log,
            receipt,
            input["attempt"].as_i64().unwrap_or(1),
            input["maxAttempts"].as_i64().unwrap_or(3),
            input["reworkReason"].as_str(),
            input["worktreePath"].as_str(),
            now,
            now
        ],
    )?;
    get_thread(conn, &id)?.ok_or_else(|| ApiError::internal("created thread not found"))
}

/// `updateThread`: only the keys present in `patch` change; `progress` is clamped and rounded,
/// the log keeps its last 16 000 characters. `receipt`, `reworkReason` and `worktreePath` set to
/// `null` are cleared.
pub fn update_thread(conn: &Connection, id: &str, patch: &Value) -> ApiResult<Option<Value>> {
    let Some(existing) = get_thread(conn, id)? else { return Ok(None) };
    let pick = |key: &str| patch.get(key).unwrap_or(&existing[key]).clone();
    let text = |key: &str| pick(key).as_str().unwrap_or_default().to_string();
    let progress = match patch.get("progress").and_then(Value::as_f64) {
        Some(p) => super::routing::js_round(p).clamp(0.0, 100.0),
        None => existing["progress"].as_f64().unwrap_or(0.0),
    };
    let log = js_tail(&text("logSnapshot"), LOG_SNAPSHOT_CHARS).to_string();
    let optional = |key: &str| -> Option<String> {
        match patch.get(key) {
            Some(Value::Null) => None,
            Some(v) => v.as_str().map(str::to_string).or_else(|| Some(v.to_string())),
            None => existing[key].as_str().map(str::to_string),
        }
    };
    let receipt = match patch.get("receipt") {
        Some(Value::Null) => None,
        Some(v) => Some(v.to_string()),
        None => existing.get("receipt").filter(|r| !r.is_null()).map(Value::to_string),
    };
    conn.execute(
        "UPDATE thread_nodes SET agent_id = ?, agent_name = ?, status = ?, progress = ?, execution_spec = ?,
            target_files_json = ?, latest_line = ?, log_snapshot = ?, receipt_json = ?, attempt = ?, max_attempts = ?,
            rework_reason = ?, worktree_path = ?, updated_at = ? WHERE id = ?",
        params![
            text("agentId"),
            text("agentName"),
            text("status"),
            progress,
            text("executionSpec"),
            json_text(&pick("targetFiles")),
            text("latestLine"),
            log,
            receipt,
            pick("attempt").as_i64().unwrap_or(1),
            pick("maxAttempts").as_i64().unwrap_or(3),
            optional("reworkReason"),
            optional("worktreePath"),
            util::now_ms(),
            id
        ],
    )?;
    get_thread(conn, id)
}

pub fn get_run(conn: &Connection, run_id: &str) -> ApiResult<Option<Value>> {
    Ok(repo::read_setting(conn, &run_key(run_id))?.flatten().filter(Value::is_object))
}

/// `saveManagedRun`: merges `state` over the stored snapshot (absent keys keep their value), bumps
/// the revision, keeps the approval facts of the first snapshot, and writes a delivery event when
/// the phase, candidate, review, cancellation or settlement changed. Returns the saved snapshot.
///
/// All of it or nothing: in the caller's transaction, else in one of its own.
pub fn save_run(conn: &Connection, run_id: &str, state: &Value) -> ApiResult<Value> {
    if !conn.is_autocommit() {
        return save_run_in(conn, run_id, state);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let saved = save_run_in(&tx, run_id, state)?;
    tx.commit()?;
    Ok(saved)
}

fn save_run_in(conn: &Connection, run_id: &str, state: &Value) -> ApiResult<Value> {
    let previous = get_run(conn, run_id)?;
    let session = state["sessionId"].as_str().unwrap_or_default();
    if previous.as_ref().is_some_and(|p| p["sessionId"] != session) {
        return Err(ApiError::conflict("运行与会话不匹配", None));
    }
    let mut snapshot: Map<String, Value> = previous.as_ref().and_then(|p| p.as_object().cloned()).unwrap_or_default();
    if let Some(patch) = state.as_object() {
        for (k, v) in patch.iter().filter(|(k, _)| *k != super::late::STAMP) {
            snapshot.insert(k.clone(), v.clone());
        }
    }
    // Whoever stores a run may know of fewer of these than others have noted.
    if let Some(earlier) = previous.as_ref().map(|p| &p[carry_on::KEPT_REFS]).filter(|kept| kept.is_array()) {
        let all = super::kept_refs::union(earlier, &state[carry_on::KEPT_REFS]);
        snapshot.insert(carry_on::KEPT_REFS.into(), json!(all));
    }
    // A half done merge that was put right leaves nothing behind, nor another order of the rest.
    if snapshot.get(MERGE_LEFT).is_some_and(Value::is_null) {
        snapshot.shift_remove(MERGE_LEFT);
    }
    super::late::note_stored(conn, run_id, state)?;
    let prev = previous.as_ref();
    let mut set = |key: &str, value: Option<Value>| match value {
        Some(v) if !v.is_null() || key == "cancelled" => {
            snapshot.insert(key.into(), v);
        }
        _ => {
            snapshot.remove(key);
        }
    };
    set("runId", Some(json!(run_id)));
    set("sessionId", Some(json!(session)));
    for key in ["phase", "workspace", "threadIds", "goal"] {
        set(key, state.get(key).cloned());
    }
    set("revision", Some(json!(prev.and_then(|p| p["revision"].as_i64()).unwrap_or(0) + 1)));
    set("schemaVersion", if prev.is_some() { prev.map(|p| p["schemaVersion"].clone()) } else { Some(json!(1)) });
    for key in ["originalSha", "repository", "originalBranch", "workspaceKey", "supervisorId", "allowAutoPublish"] {
        let kept = prev.map(|p| p[key].clone()).filter(|v| !v.is_null());
        set(key, kept.or_else(|| state.get(key).cloned()));
    }
    let cancelled = match prev.map(|p| &p["cancelled"]) {
        Some(v) if truthy(v) => Some(v.clone()),
        _ => state.get("cancelled").cloned(),
    };
    match cancelled {
        Some(v) if !v.is_null() => {
            snapshot.insert("cancelled".into(), v);
        }
        _ => {
            snapshot.remove("cancelled");
        }
    }
    let mut snapshot = Value::Object(snapshot);
    note_undo_from(prev, &mut snapshot);
    repo::write_setting(conn, &run_key(run_id), &snapshot)?;
    let changed = |key: &dyn Fn(&Value) -> Value| prev.map(key) != Some(key(&snapshot));
    let receipt = delivery::project(&snapshot);
    if repo::get_session(conn, session)?.is_some()
        && (changed(&|v| v["phase"].clone())
            || changed(&|v| v["candidateSha"].clone())
            || changed(&|v| v["review"]["sha"].clone())
            || changed(&|v| v["cancelled"].clone())
            || changed(&|v| v["settled"].clone()))
    {
        conn.execute(
            "INSERT INTO delivery_events (run_id, revision, session_id, phase, candidate, reason, checked_json, recorded_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                run_id,
                snapshot["revision"].as_i64().unwrap_or(0),
                session,
                snapshot["phase"].as_str().unwrap_or_default(),
                receipt["candidate"].as_str(),
                receipt["reason"].as_str().unwrap_or_default(),
                receipt["verified"].to_string(),
                util::now_ms()
            ],
        )?;
    }
    // Every path that merges a run ends here, in its caller's transaction; payroll is idempotent.
    if receipt["reason"] == "MERGED" {
        crate::world::payroll::on_merged(conn, run_id, &snapshot, &receipt);
    }
    Ok(snapshot)
}

/// Changes a few fields of the stored run as it is now, whatever others stored since it ended in `phase`
/// with the message `feedback`; nothing when it is not at that end any more. The caller's transaction.
pub fn amend(conn: &Connection, run_id: &str, phase: &str, feedback: &Value, change: impl FnOnce(&mut Value)) -> ApiResult<()> {
    if let Some(mut run) = get_run(conn, run_id)?.filter(|run| run["phase"] == phase && run["feedbackId"] == *feedback) {
        change(&mut run);
        save_run(conn, run_id, &run)?;
    }
    Ok(())
}

/// The first revision of a run that shows the write-back it shows now, while that can be undone. Later ones
/// only wrap the run up, so an undo asked for from any of them means the same write-back.
const UNDO_FROM: &str = "undoFrom";

fn note_undo_from(prev: Option<&Value>, next: &mut Value) {
    if !is_over(next) {
        if let Some(next) = next.as_object_mut() {
            next.remove(UNDO_FROM);
        }
        return;
    }
    let same = prev.filter(|p| is_over(p) && p["writeBack"] == next["writeBack"]);
    // Stored by an earlier version, a run has no such field yet.
    next[UNDO_FROM] = same.map_or(&next["revision"], |p| if p[UNDO_FROM].is_i64() { &p[UNDO_FROM] } else { &p["revision"] }).clone();
}

/// Whether `run` showed the write-back it shows now at its `revision` already.
pub fn shows_write_back(run: &Value, revision: &Value) -> bool {
    let last = run["revision"].as_i64();
    let first = run[UNDO_FROM].as_i64().or(last);
    revision.as_i64().is_some_and(|r| first.is_some_and(|first| first <= r) && last.is_some_and(|last| r <= last))
}

/// A JavaScript truthiness test for the JSON values a snapshot holds.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// What the user can do now with a stored run that is back where it was before a "go on".
fn what_now(conn: &Connection, run: &Value) -> ApiResult<String> {
    let mut limits = Map::new();
    for (task, thread) in run["taskThreads"].as_object().into_iter().flatten() {
        let thread = get_thread(conn, thread.as_str().unwrap_or_default())?;
        limits.insert(task.clone(), thread.map_or(Value::Null, |t| t["maxAttempts"].clone()));
    }
    let attempts = run["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
    let tries = carry_on::tries_left(attempts, &carry_on::tasks(run), |id| limits.get(id).and_then(Value::as_i64));
    Ok(carry_on::what_now(run, tries))
}

/// What is told of a stored run that is back where it was: how it stands, and then what the user can do. That is for
/// the recovery list to say as long as nobody has looked at it.
fn back_told(conn: &Connection, run: &Value, found: &Found) -> ApiResult<String> {
    let now = if *found == Found::There { what_now(conn, run)? } else { String::new() };
    Ok(format!("{}{now}", carry_on::back_again(run, found)))
}

/// A run whose dispatch failed before anything of it was started. The delivery that a "go on" started from was looked at
/// for the click.
pub fn mark_unstarted(conn: &Connection, run_id: &str, why: &str) -> ApiResult<()> {
    if let Some(mut run) = get_run(conn, run_id)? {
        if carry_on::put_back_stored(&mut run) {
            run["summary"] = json!(format!("{why}{}", back_told(conn, &run, &Found::There)?));
        } else {
            run["interruptedPhase"] = run["phase"].clone();
            run["phase"] = json!("INTERRUPTED");
            run["summary"] = json!(why);
        }
        save_run(conn, run_id, &run)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn recover(conn: &mut Connection) -> ApiResult<usize> {
    recover_where(conn, |_| true)
}

/// `recoverManagedRuns`, run once at start-up before any socket connects: runs that were preparing,
/// running, reviewing or publishing when the kernel stopped are marked interrupted, their open
/// threads failed, and the session told so. One transaction.
///
/// Most starts find none. Those only read, so another process that writes for long cannot stop them.
///
/// Only runs whose id is `wanted`: the end of another one may still be on its way (`late::at_start`).
pub fn recover_where(conn: &mut Connection, wanted: impl Fn(&str) -> bool) -> ApiResult<usize> {
    if interrupted(&*conn.transaction_with_behavior(TransactionBehavior::Deferred)?, &wanted)?.is_empty() {
        return Ok(0);
    }
    let tx = begin_immediate(conn)?;
    // Read again: they may have been dealt with while this waited for the write lock.
    let count = recover_runs_in(&tx, &wanted)?;
    tx.commit()?;
    Ok(count)
}

/// Puts back any session whose status still claims someone is working (`EXECUTING` / `PLANNING`)
/// when no `runs_left` run belongs to it. Must run after [`recover_where`] and
/// `scheduled_turn::settle_cut_off`, and before any connection or scheduled-task tick can begin
/// new work.
///
/// Most starts find none; those only read and take no write lock.
pub fn put_back_working_sessions(conn: &mut Connection, wanted: impl Fn(&str) -> bool) -> ApiResult<usize> {
    if orphan_working_sessions(&*conn.transaction_with_behavior(TransactionBehavior::Deferred)?, &wanted)?.is_empty() {
        return Ok(0);
    }
    let tx = begin_immediate(conn)?;
    // Read again under the write lock.
    let count = put_back_working_sessions_in(&tx, &wanted)?;
    tx.commit()?;
    Ok(count)
}

fn begin_immediate(conn: &mut Connection) -> ApiResult<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|error| {
        if crate::db::busy::is_busy(&error) {
            ApiError::from(error).retold("数据库正被别的程序占着，稍后再打开。你的数据没有损坏。", "DATABASE_BUSY")
        } else {
            error.into()
        }
    })
}

fn recover_runs_in(tx: &Connection, wanted: &impl Fn(&str) -> bool) -> ApiResult<usize> {
    let mut count = 0;
    for run in interrupted(tx, wanted)? {
        let phase = run["phase"].as_str().unwrap_or_default();
        let Some(run_id) = run["runId"].as_str().map(str::to_string) else { continue };
        let session_id = run["sessionId"].as_str().unwrap_or_default().to_string();
        let Some(session) = repo::get_session(tx, &session_id)? else { continue };
        let cancelled = run["cancelled"] == true;
        // First of all, for it tells the members too: of a run that never began there is no candidate to look at.
        // One an earlier version stored has no card to go back to; it can be gone on with as before.
        if run[CARD_BEFORE].is_object() && put_back(tx, &run_id, "这一轮还没有开始，程序就关闭了，没有做任何改动。")?.is_some()
        {
            let note = "有一轮刚批准、还没有开始，程序就关闭了。批准没有用掉，方案回到了待批准，请在方案卡片上重新批准。";
            super::store::add_message(tx, &session_id, ("system", "恢复检查"), "SYSTEM_EVENT", note)?;
            count += 1;
            continue;
        }
        for id in run["threadIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(thread) = get_thread(tx, id)?
                && thread["sessionId"] == session_id.as_str()
                && thread["status"] != "FAILED"
                && thread["status"] != "DONE"
            {
                let line = if cancelled { "已取消，保留现场" } else { "执行中断，需核对候选，未自动重跑" };
                update_thread(tx, id, &json!({"status": "FAILED", "latestLine": line}))?;
            }
        }
        let mut note = String::from(if cancelled {
            "本轮执行已取消，已保留现场。"
        } else {
            "本轮执行因重启而中断，未自动重跑。"
        });
        let after_stop = carry_on::after_stop(&run);
        if let Some(told) = &after_stop {
            note.push_str(told);
        }
        if let Some(b) = run["candidateBranch"].as_str().filter(|b| !b.is_empty() && after_stop.is_none()) {
            note.push_str(&format!("候选分支：{b}。"));
        }
        if let Some(p) = run["candidatePath"].as_str().filter(|p| !p.is_empty() && after_stop.is_none()) {
            note.push_str(&format!("候选工作树：{p}。"));
        }
        if phase == "PUBLISHING" && run["targetKind"] == crate::local::work::LOCAL_FOLDER {
            // What was found of the write-back (`local::settle::recover_all`, before this).
            note = run["writeBack"]["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("重启前正要写回你的文件夹，还没有写。").into();
        } else if phase == "PUBLISHING" {
            note.push_str("重启前有合入操作，请先核对实际 Git 提交。");
        }
        let mut next = run.clone();
        next["phase"] = json!("INTERRUPTED");
        if phase == "PUBLISHING" && run["targetKind"] == crate::local::work::LOCAL_FOLDER && !cancelled && super::delivery::has_review(&run)
        {
            // Reviewed already: only the user's click on the write-back is missing.
            next["phase"] = json!("REVIEWED");
            next["settled"] = json!(true);
        }
        if run[CARD_BEFORE].is_object() {
            next[CARD_BEFORE] = Value::Null; // a member was at work
        }
        next["interruptedPhase"] = json!(phase);
        // A "go on" that did not come to its end is as if nobody had clicked.
        let mut before = run.clone();
        if carry_on::put_back_stored(&mut before) {
            note = format!("续做因重启而中断，没有自动重跑，{}", back_told(tx, &before, &carry_on::after_restart(&before))?);
            next = before;
        }
        next["summary"] = json!(note);
        save_run(tx, &run_id, &next)?;
        if session["planStatus"] == "EXECUTING" {
            super::store::set_status(tx, &session_id, "IDLE", None)?;
        }
        super::store::add_message(tx, &session_id, ("system", "恢复检查"), "SYSTEM_EVENT", &note)?;
        count += 1;
    }
    Ok(count)
}

/// Session statuses that claim someone is currently working (`EXECUTING` or `PLANNING`).
const WORKING_SESSION_STATUSES: [&str; 2] = ["EXECUTING", "PLANNING"];

/// Sessions whose status still claims someone is working (`EXECUTING` / `PLANNING`), with no
/// `runs_left` run. Runs after `recover_where` and `scheduled_turn::settle_cut_off`, before any
/// connection or scheduled-task tick can start new work.
fn orphan_working_sessions(conn: &Connection, wanted: &impl Fn(&str) -> bool) -> ApiResult<Vec<(String, String)>> {
    let mut found = Vec::new();
    for session in repo::list_sessions(conn)? {
        let status = session["planStatus"].as_str().unwrap_or_default();
        if !WORKING_SESSION_STATUSES.contains(&status) {
            continue;
        }
        let Some(sid) = session["id"].as_str() else { continue };
        let runs = repo::list_managed_runs(conn, Some(sid))?;
        if runs.iter().any(|run| !wanted(run["runId"].as_str().unwrap_or_default())) {
            continue;
        }
        found.push((sid.to_string(), status.to_string()));
    }
    Ok(found)
}

fn put_back_working_sessions_in(tx: &Connection, wanted: &impl Fn(&str) -> bool) -> ApiResult<usize> {
    let mut count = 0;
    for (sid, status) in orphan_working_sessions(tx, wanted)? {
        let (rest_status, rest_progress) = super::planning::without_work(tx, &sid)?;
        super::store::set_status(tx, &sid, rest_status, rest_progress)?;
        let note = if status == "PLANNING" {
            "上次软件关掉时，这个对话还显示在规划或回答，但现在没有在进行的规划，状态已放回。刚才发的话要是没有得到回答，请重新发一次。"
        } else {
            "上次软件关掉时，这个对话还显示“执行中”，但现在没有成员在做，状态已放回。刚才发的要求要是没有结果，请重新发一次。"
        };
        super::store::add_message(tx, &sid, ("system", "恢复检查"), "SYSTEM_EVENT", note)?;
        count += 1;
    }
    Ok(count)
}

/// The runs `recover` has to mark: at work when the kernel stopped, in a session that still exists.
fn interrupted(conn: &Connection, wanted: impl Fn(&str) -> bool) -> ApiResult<Vec<Value>> {
    let mut found = Vec::new();
    for run in repo::list_managed_runs(conn, None)? {
        // One that keeps its card has not begun, whatever else could still be stored of it.
        let at_work = ["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&run["phase"].as_str().unwrap_or_default())
            || (run[CARD_BEFORE].is_object() && never_began(&run));
        if at_work
            && wanted(run["runId"].as_str().unwrap_or_default())
            && repo::get_session(conn, run["sessionId"].as_str().unwrap_or_default())?.is_some()
        {
            found.push(run);
        }
    }
    Ok(found)
}

/// `inspectRecoveryClaim`: the stored claim key and payload of a recovery request, and whether the
/// same request was already claimed. A key reused for another request is refused.
pub fn inspect_claim(conn: &Connection, session_id: &str, run_id: &str, request: &Value) -> ApiResult<(Value, String, String, bool)> {
    let run = get_run(conn, run_id)?;
    let Some(run) = run.filter(|r| r["sessionId"] == session_id && r["runId"].as_str().is_none_or(|id| id == run_id)) else {
        return Err(ApiError::conflict("运行不存在或与会话不匹配", None));
    };
    if repo::get_session(conn, session_id)?.is_none() {
        return Err(ApiError::conflict("运行不存在或与会话不匹配", None));
    }
    let key_text = request["idempotencyKey"].as_str().unwrap_or_default();
    if key_text.trim().is_empty() {
        return Err(ApiError::conflict("确认操作缺少幂等键", None));
    }
    let key = format!("recovery_claim:{}", json!([run_id, key_text]));
    let mut payload = Map::new();
    payload.insert("sessionId".into(), json!(session_id));
    for k in ["action", "revision", "expectedSha", "taskId", "agentId"] {
        if let Some(v) = request.get(k).filter(|v| !v.is_null()) {
            payload.insert(k.into(), v.clone());
        }
    }
    let payload = Value::Object(payload).to_string();
    let existing: Option<String> = conn.query_row("SELECT value_json FROM app_settings WHERE key = ?", [&key], |r| r.get(0)).optional()?;
    if existing.as_ref().is_some_and(|e| *e != payload) {
        return Err(ApiError::conflict("幂等键已用于不同的确认请求", None));
    }
    Ok((run, key, payload, existing.is_some()))
}

/// `claimRecovery`: `Ok(false)` for a duplicate.
pub fn claim(conn: &Connection, session_id: &str, run_id: &str, request: &Value) -> ApiResult<bool> {
    let (run, key, payload, duplicate) = inspect_claim(conn, session_id, run_id, request)?;
    if duplicate {
        return Ok(false);
    }
    if request["revision"].as_i64() != Some(run["revision"].as_i64().unwrap_or(0)) {
        return Err(ApiError::conflict("恢复版本已变化，请刷新后重试", None));
    }
    let expected = run["candidateSha"].as_str().or(run["originalSha"].as_str()).unwrap_or_default();
    if request["expectedSha"].as_str() != Some(expected) {
        return Err(ApiError::conflict("预期提交已变化，请刷新后重试", None));
    }
    let action = request["action"].as_str().unwrap_or_default();
    let missing = |k: &str| !truthy(&run[k]);
    if action != "end"
        && action != "dismiss"
        && (run["cancelled"] == true
            || run["schemaVersion"] != 1
            || ["originalSha", "repository", "originalBranch", "workspaceKey", "supervisorId", "planId", "policy"]
                .iter()
                .any(|k| missing(k))
            || run["tasks"].as_array().is_none_or(Vec::is_empty))
    {
        return Err(ApiError::conflict("运行已取消或缺少审批依据，无法继续", None));
    }
    if action == "reassign"
        && (request["agentId"].as_str().is_none_or(|a| a.trim().is_empty())
            || !run["tasks"].as_array().is_some_and(|t| t.iter().any(|t| t["id"] == request["taskId"])))
    {
        return Err(ApiError::conflict("改派需要有效的任务与成员", None));
    }
    conn.execute("INSERT INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)", params![key, payload, util::now_ms()])?;
    save_run(conn, run_id, &run)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let dir = util::test_dir("runs");
        let conn = crate::db::open_database(&dir).unwrap().conn;
        repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        conn
    }

    #[test]
    fn save_merges_keeps_approval_facts_and_records_delivery_events() {
        let conn = db();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        let first = json!({"sessionId": session, "phase": "PREPARING", "threadIds": [], "originalSha": "a", "allowAutoPublish": true, "planId": "p"});
        let saved = save_run(&conn, "run_p", &first).unwrap();
        assert_eq!((saved["revision"].as_i64(), saved["schemaVersion"].as_i64()), (Some(1), Some(1)));
        let next = json!({"sessionId": session, "phase": "RUNNING", "threadIds": ["t"], "originalSha": "other", "allowAutoPublish": false, "cancelled": true});
        let saved = save_run(&conn, "run_p", &next).unwrap();
        assert_eq!(saved["revision"], 2);
        assert_eq!(saved["originalSha"], "a", "approval facts of the first snapshot stay");
        assert_eq!(saved["allowAutoPublish"], true);
        assert_eq!(saved["planId"], "p", "absent keys keep their value");
        let later = json!({"sessionId": session, "phase": "RUNNING", "threadIds": ["t"], "cancelled": false});
        assert_eq!(save_run(&conn, "run_p", &later).unwrap()["cancelled"], true, "a cancellation is never undone");
        let events: i64 = conn.query_row("SELECT count(*) FROM delivery_events WHERE run_id = 'run_p'", [], |r| r.get(0)).unwrap();
        assert_eq!(events, 2, "the third save changed nothing a receipt shows");
        assert!(save_run(&conn, "run_p", &json!({"sessionId": "other", "phase": "X", "threadIds": []})).is_err());
    }

    #[test]
    fn threads_are_created_updated_and_recovered() {
        let mut conn = db();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        let t = create_thread(&conn, &json!({"id": "thr_x", "sessionId": session, "agentId": "codex", "agentName": "Codex", "title": "t", "status": "PENDING", "progress": 0, "executionSpec": "e", "targetFiles": ["a"], "attachments": [], "latestLine": "", "logSnapshot": "", "attempt": 1, "maxAttempts": 6})).unwrap();
        assert_eq!(t["maxAttempts"], 6);
        let u = update_thread(&conn, "thr_x", &json!({"status": "RUNNING", "progress": 150.4, "logSnapshot": "x".repeat(20_000)}))
            .unwrap()
            .unwrap();
        assert_eq!((u["status"].as_str(), u["progress"].as_i64()), (Some("RUNNING"), Some(100)));
        assert_eq!(u["logSnapshot"].as_str().unwrap().len(), LOG_SNAPSHOT_CHARS);
        save_run(
            &conn,
            "run_q",
            &json!({"sessionId": session, "phase": "RUNNING", "threadIds": ["thr_x"], "candidateBranch": "agentoffice/run-q"}),
        )
        .unwrap();
        assert_eq!(recover(&mut conn).unwrap(), 1);
        let run = get_run(&conn, "run_q").unwrap().unwrap();
        assert_eq!((run["phase"].as_str(), run["interruptedPhase"].as_str()), (Some("INTERRUPTED"), Some("RUNNING")));
        assert!(run["summary"].as_str().unwrap().starts_with("本轮执行因重启而中断，未自动重跑。候选分支：agentoffice/run-q。"));
        assert_eq!(get_thread(&conn, "thr_x").unwrap().unwrap()["status"], "FAILED");
        assert_eq!(recover(&mut conn).unwrap(), 0, "safe to repeat");
    }

    // A CLI's `--mcp-stdio` process may be writing when the kernel starts again. The check of
    // interrupted runs waits for it; failing would stop the start.
    #[test]
    fn recovery_waits_for_a_write_of_another_process() {
        use std::cell::RefCell;
        thread_local!(static WRITER: RefCell<Option<Connection>> = const { RefCell::new(None) });

        let dir = util::test_dir("runs-busy");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        save_run(&conn, "run_b", &json!({"sessionId": session, "phase": "RUNNING", "threadIds": []})).unwrap();

        let writer = crate::db::open_database(&dir).unwrap().conn;
        writer.execute_batch("BEGIN IMMEDIATE; UPDATE sessions SET title = 'written meanwhile';").unwrap();
        WRITER.set(Some(writer));
        // SQLite calls this only where it is willing to wait: there the other process finishes.
        conn.busy_handler(Some(|_| WRITER.take().is_some_and(|writer| writer.execute_batch("COMMIT").is_ok()))).unwrap();

        let recovered = recover(&mut conn);
        assert_eq!(recovered.map_err(|e| e.message), Ok(1));
        assert!(WRITER.take().is_none(), "the write was in the way");
        assert_eq!(get_run(&conn, "run_b").unwrap().unwrap()["phase"], "INTERRUPTED");
        assert_eq!(repo::list_sessions(&conn).unwrap()[0]["title"], "written meanwhile");
    }

    // An index build of the MCP process can write for longer than anyone waits.
    #[test]
    fn a_start_with_nothing_to_recover_needs_no_write_lock() {
        let dir = util::test_dir("runs-idle");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        save_run(&conn, "run_d", &json!({"sessionId": session, "phase": "MERGED", "threadIds": []})).unwrap();
        let writer = crate::db::open_database(&dir).unwrap().conn;
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        assert_eq!(recover(&mut conn).map_err(|e| e.message), Ok(0));
    }

    #[test]
    fn a_run_recovered_by_another_process_meanwhile_is_left_alone() {
        use std::cell::RefCell;
        thread_local!(static WRITER: RefCell<Option<Connection>> = const { RefCell::new(None) });

        let dir = util::test_dir("runs-twice");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        save_run(&conn, "run_t", &json!({"sessionId": session, "phase": "RUNNING", "threadIds": []})).unwrap();

        // Not committed yet, so the first look still finds the run at work.
        let writer = crate::db::open_database(&dir).unwrap().conn;
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let theirs = json!({"sessionId": session, "phase": "INTERRUPTED", "threadIds": [], "summary": "另一个进程记下的"});
        let theirs = save_run(&writer, "run_t", &theirs).unwrap();
        WRITER.set(Some(writer));
        conn.busy_handler(Some(|_| WRITER.take().is_some_and(|writer| writer.execute_batch("COMMIT").is_ok()))).unwrap();

        assert_eq!(recover(&mut conn).map_err(|e| e.message), Ok(0));
        assert!(WRITER.take().is_none(), "the write was in the way");
        assert_eq!(get_run(&conn, "run_t").unwrap().unwrap(), theirs);
        assert!(repo::list_messages(&conn, &session).unwrap().is_empty(), "said twice");
    }

    #[test]
    fn recovery_claims_are_idempotent() {
        let conn = db();
        let session = repo::list_sessions(&conn).unwrap()[0]["id"].as_str().unwrap().to_string();
        save_run(&conn, "run_r", &json!({"sessionId": session, "phase": "INTERRUPTED", "threadIds": []})).unwrap();
        let req = json!({"action": "end", "revision": 1, "expectedSha": "", "idempotencyKey": "k"});
        assert!(claim(&conn, &session, "run_r", &req).unwrap());
        assert!(!claim(&conn, &session, "run_r", &req).unwrap());
        let other = json!({"action": "dismiss", "revision": 2, "expectedSha": "", "idempotencyKey": "k"});
        assert!(claim(&conn, &session, "run_r", &other).is_err());
    }

    async fn init_git_repo(dir: &std::path::Path, branch: &str) -> String {
        let run_git = |args: &[&str]| {
            let dir = dir.to_path_buf();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let out = crate::worktree::git_limited(&dir, &refs, std::time::Duration::from_secs(10)).await;
                assert!(out.ok, "git {refs:?} failed: {}\n{}", out.stderr, crate::process::git::tests::how_it_ended());
                out.stdout.trim().to_string()
            }
        };
        run_git(&["init", "-q", "-b", branch]).await;
        run_git(&["config", "core.autocrlf", "false"]).await;
        run_git(&["config", "core.eol", "lf"]).await;
        run_git(&["-c", "user.name=Tester", "-c", "user.email=test@example.org", "commit", "--allow-empty", "-qm", "baseline"]).await;
        run_git(&["rev-parse", "HEAD"]).await
    }

    fn sample_plan(plan_id: &str) -> Value {
        json!({
            "planId": plan_id,
            "revisionCount": 2,
            "status": "APPROVED",
            "originalGoal": "实现测试目标",
            "planMarkdown": "方案",
            "attachmentIds": ["att_1"],
            "disablePrerequisites": true,
            "proposedTasks": [{
                "id": "task",
                "agentId": "worker",
                "title": "实现",
                "executionSpec": "执行",
                "targetFiles": ["a.ts"]
            }]
        })
    }

    // TS: recovery-repository.test.ts — 审批快照锁定 Git 基线、授权和工作区原始路径，后续部分更新保留证据并递增修订号
    #[tokio::test]
    async fn approval_snapshot_locks_git_baseline_and_partial_updates_preserve_evidence() {
        let root = util::test_dir("mt2a-approval-snapshot");
        let workspace = root.join("测试 仓库");
        std::fs::create_dir_all(&workspace).unwrap();
        let baseline = init_git_repo(&workspace, "release/v1").await;

        let db_dir = root.join("data");
        std::fs::create_dir_all(&db_dir).unwrap();
        let conn = crate::db::open_database(&db_dir).unwrap().conn;
        let ws_key = workspace.to_string_lossy().into_owned();
        let session = repo::create_session(
            &conn,
            repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
            &ws_key,
            "supervisor",
        )
        .unwrap();
        let sid = session["id"].as_str().unwrap().to_string();

        let approval = super::super::managed::approval_workspace(&ws_key).await.unwrap();
        let mut locked = Map::new();
        locked.insert("task".into(), json!("worker"));
        let record = super::super::approve::run_record(
            &session,
            "supervisor",
            &sample_plan("approved"),
            &locked,
            approval,
            json!({"maxConcurrency": 2}),
        );
        let run = save_run(&conn, "run_approved", &record).unwrap();

        let expected_repo = super::super::git_run::realpath(&workspace.join(".git")).unwrap().to_string_lossy().into_owned();
        let expected_ws = super::super::git_run::realpath(&workspace).unwrap().to_string_lossy().into_owned();
        assert_eq!(run["schemaVersion"], 1);
        assert_eq!(run["revision"], 1);
        assert_eq!(run["repository"], expected_repo);
        assert_eq!(run["workspaceKey"], ws_key);
        assert_eq!(run["workspace"], expected_ws);
        assert_eq!(run["originalBranch"], "refs/heads/release/v1");
        assert_eq!(run["originalSha"], baseline);
        assert_eq!(run["supervisorId"], "supervisor");
        assert_eq!(run["allowAutoPublish"], true);
        assert_eq!(run["lockedAgentIds"], json!({"task": "worker"}));

        save_run(
            &conn,
            "run_approved",
            &json!({"sessionId": sid, "phase": "RUNNING", "threadIds": [], "originalSha": "changed", "taskThreads": {"task": "thread"}}),
        )
        .unwrap();
        save_run(&conn, "run_approved", &json!({"sessionId": sid, "phase": "RUNNING", "threadIds": []})).unwrap();

        let saved = get_run(&conn, "run_approved").unwrap().unwrap();
        assert_eq!(saved["revision"], 3);
        assert_eq!(saved["originalSha"], baseline);
        assert_eq!(saved["originalBranch"], "refs/heads/release/v1");
        assert_eq!(saved["taskThreads"], json!({"task": "thread"}));
        assert_eq!(saved["lockedAgentIds"], json!({"task": "worker"}));
    }

    // TS: recovery-repository.test.ts — {派发前/执行中/提交后/验收中/合入中}连续重启两次保留已交付线程和其他会话，仅记录一次中断
    #[test]
    fn repeated_recovery_across_phases_preserves_done_and_foreign_threads_and_logs_once() {
        let cases = [
            ("派发前", "PREPARING", None),
            ("执行中", "RUNNING", None),
            ("提交后", "RUNNING", Some("c".repeat(40))),
            ("验收中", "REVIEWING", Some("c".repeat(40))),
            ("合入中", "PUBLISHING", Some("c".repeat(40))),
        ];
        for (point, phase, candidate_sha) in cases {
            let dir = util::test_dir("mt2a-recover-phases");
            let (sid, other_id, done, active_id, foreign) = {
                let conn = crate::db::open_database(&dir).unwrap().conn;
                let s1 = repo::create_session(
                    &conn,
                    repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
                    "/w",
                    "supervisor",
                )
                .unwrap();
                let s2 = repo::create_session(
                    &conn,
                    repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
                    "/w",
                    "another",
                )
                .unwrap();
                let sid = s1["id"].as_str().unwrap().to_string();
                let other_id = s2["id"].as_str().unwrap().to_string();

                let done = create_thread(
                    &conn,
                    &json!({
                        "sessionId": sid, "agentId": "worker", "agentName": "执行者", "title": "实现",
                        "status": "DONE", "progress": 100, "executionSpec": "执行", "targetFiles": [],
                        "attachments": [], "latestLine": "现场", "logSnapshot": "", "attempt": 1, "maxAttempts": 3,
                        "receipt": {"status": "PASSED", "durationMs": 1, "filesChanged": 1, "additions": 1, "deletions": 0, "summary": "已交付", "files": [], "verifiedAt": 100}
                    }),
                )
                .unwrap();
                let active = create_thread(
                    &conn,
                    &json!({
                        "sessionId": sid, "agentId": "worker", "agentName": "执行者", "title": "实现",
                        "status": "RUNNING", "progress": 20, "executionSpec": "执行", "targetFiles": [],
                        "attachments": [], "latestLine": "现场", "logSnapshot": "", "attempt": 1, "maxAttempts": 3
                    }),
                )
                .unwrap();
                let foreign = create_thread(
                    &conn,
                    &json!({
                        "sessionId": other_id, "agentId": "worker", "agentName": "执行者", "title": "实现",
                        "status": "RUNNING", "progress": 20, "executionSpec": "执行", "targetFiles": [],
                        "attachments": [], "latestLine": "现场", "logSnapshot": "", "attempt": 1, "maxAttempts": 3
                    }),
                )
                .unwrap();

                let mut state = json!({
                    "sessionId": sid,
                    "phase": phase,
                    "threadIds": [done["id"], active["id"], foreign["id"]],
                });
                if let Some(sha) = &candidate_sha {
                    state["candidateSha"] = json!(sha);
                }
                save_run(&conn, "run_main", &state).unwrap();
                save_run(&conn, "run_other", &json!({"sessionId": other_id, "phase": "PUBLISHED", "threadIds": [foreign["id"]]})).unwrap();
                (sid, other_id, done, active["id"].as_str().unwrap().to_string(), foreign)
            };

            let mut first_rev = None;
            for pass in 0..2 {
                let mut conn = crate::db::open_database(&dir).unwrap().conn;
                let recovered = recover(&mut conn).unwrap();
                assert_eq!(recovered, if pass == 0 { 1 } else { 0 }, "{point} pass {pass}");
                assert_eq!(get_thread(&conn, done["id"].as_str().unwrap()).unwrap().unwrap(), done, "{point}");
                assert_eq!(get_thread(&conn, foreign["id"].as_str().unwrap()).unwrap().unwrap(), foreign, "{point}");
                assert_eq!(get_thread(&conn, &active_id).unwrap().unwrap()["status"], "FAILED", "{point}");

                let run = get_run(&conn, "run_main").unwrap().unwrap();
                assert_eq!(run["phase"], "INTERRUPTED", "{point}");
                assert_eq!(run["interruptedPhase"], phase, "{point}");
                assert_eq!(run["candidateSha"].as_str().map(str::to_string), candidate_sha, "{point}");
                let rev = run["revision"].as_i64().unwrap();
                if let Some(prev) = first_rev {
                    assert_eq!(rev, prev, "{point} revision must not grow on second recover");
                } else {
                    first_rev = Some(rev);
                }

                let own_events = repo::list_messages(&conn, &sid).unwrap().into_iter().filter(|m| m["type"] == "SYSTEM_EVENT").count();
                let other_events =
                    repo::list_messages(&conn, &other_id).unwrap().into_iter().filter(|m| m["type"] == "SYSTEM_EVENT").count();
                assert_eq!(own_events, 1, "{point}");
                assert_eq!(other_events, 0, "{point}");

                let other_run = get_run(&conn, "run_other").unwrap().unwrap();
                assert_eq!(other_run["phase"], "PUBLISHED", "{point}");
                assert_eq!(other_run["revision"], 1, "{point}");
            }
        }
    }

    // TS: recovery-repository.test.ts — 跨连接确认校验归属、预期提交和修订号，重启后相同请求幂等，复用键改派其他成员被拒绝
    #[test]
    fn cross_connection_claim_validates_ownership_sha_revision_and_reassignment() {
        let dir = util::test_dir("mt2a-cross-claim");
        let baseline = "a".repeat(40);
        let candidate = "b".repeat(40);
        let (sid, other_id) = {
            let conn = crate::db::open_database(&dir).unwrap().conn;
            let s1 = repo::create_session(
                &conn,
                repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
                "/w",
                "supervisor",
            )
            .unwrap();
            let s2 = repo::create_session(
                &conn,
                repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
                "/w",
                "another",
            )
            .unwrap();
            let sid = s1["id"].as_str().unwrap().to_string();
            let other_id = s2["id"].as_str().unwrap().to_string();
            save_run(
                &conn,
                "run_approved",
                &json!({
                    "sessionId": sid,
                    "phase": "INTERRUPTED",
                    "threadIds": [],
                    "originalSha": baseline,
                    "candidateSha": candidate,
                    "repository": "/w/.git",
                    "originalBranch": "refs/heads/main",
                    "workspaceKey": "/w",
                    "supervisorId": "supervisor",
                    "planId": "approved",
                    "policy": {"maxConcurrency": 2},
                    "tasks": [{"id": "task", "agentId": "worker"}]
                }),
            )
            .unwrap();
            (sid, other_id)
        };

        let request = json!({
            "action": "reassign",
            "revision": 1,
            "expectedSha": candidate,
            "idempotencyKey": "key",
            "taskId": "task",
            "agentId": "worker"
        });

        {
            let conn1 = crate::db::open_database(&dir).unwrap().conn;
            let conn2 = crate::db::open_database(&dir).unwrap().conn;

            let err = claim(&conn1, &other_id, "run_approved", &request).unwrap_err();
            assert!(err.message.contains("会话"), "{}", err.message);

            let mut wrong_sha = request.clone();
            wrong_sha["expectedSha"] = json!(baseline);
            let err = claim(&conn1, &sid, "run_approved", &wrong_sha).unwrap_err();
            assert!(err.message.contains("提交"), "{}", err.message);

            let mut blank_key = request.clone();
            blank_key["idempotencyKey"] = json!(" ");
            let err = claim(&conn1, &sid, "run_approved", &blank_key).unwrap_err();
            assert!(err.message.contains("幂等"), "{}", err.message);

            let mut no_agent = request.clone();
            no_agent.as_object_mut().unwrap().remove("agentId");
            let err = claim(&conn1, &sid, "run_approved", &no_agent).unwrap_err();
            assert!(err.message.contains("改派"), "{}", err.message);

            let mut missing_task = request.clone();
            missing_task["taskId"] = json!("missing");
            let err = claim(&conn1, &sid, "run_approved", &missing_task).unwrap_err();
            assert!(err.message.contains("改派"), "{}", err.message);

            assert!(!inspect_claim(&conn2, &sid, "run_approved", &request).unwrap().3);
            assert!(claim(&conn1, &sid, "run_approved", &request).unwrap(), "first connection claims");
            assert!(!claim(&conn2, &sid, "run_approved", &request).unwrap(), "second connection sees duplicate");

            let mut other_key = request.clone();
            other_key["idempotencyKey"] = json!("other");
            let err = claim(&conn2, &sid, "run_approved", &other_key).unwrap_err();
            assert!(err.message.contains("版本"), "{}", err.message);
        }

        let reopened = crate::db::open_database(&dir).unwrap().conn;
        assert!(inspect_claim(&reopened, &sid, "run_approved", &request).unwrap().3);
        assert!(inspect_claim(&reopened, &other_id, "run_approved", &request).unwrap_err().message.contains("会话"));

        let mut changed_agent = request.clone();
        changed_agent["agentId"] = json!("another");
        assert!(claim(&reopened, &sid, "run_approved", &changed_agent).unwrap_err().message.contains("幂等"));

        let mut changed_action = request.clone();
        changed_action["action"] = json!("resume");
        assert!(claim(&reopened, &sid, "run_approved", &changed_action).unwrap_err().message.contains("幂等"));
        assert_eq!(get_run(&reopened, "run_approved").unwrap().unwrap()["revision"], 2);
        assert_eq!(get_run(&reopened, "run_approved").unwrap().unwrap()["phase"], "INTERRUPTED");
    }

    // TS: recovery-repository.test.ts — 尚无候选时使用审批基线，外层事务回滚后可重试，后续快照更新不丢失幂等记录
    #[test]
    fn claim_uses_original_sha_without_candidate_and_survives_later_save() {
        let dir = util::test_dir("mt2a-claim-baseline");
        let baseline = "d".repeat(40);
        let sid = {
            let conn = crate::db::open_database(&dir).unwrap().conn;
            let s = repo::create_session(
                &conn,
                repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
                "/w",
                "supervisor",
            )
            .unwrap();
            let sid = s["id"].as_str().unwrap().to_string();
            save_run(
                &conn,
                "run_base",
                &json!({
                    "sessionId": sid,
                    "phase": "INTERRUPTED",
                    "threadIds": [],
                    "originalSha": baseline,
                    "repository": "/w/.git",
                    "originalBranch": "refs/heads/main",
                    "workspaceKey": "/w",
                    "supervisorId": "supervisor",
                    "planId": "approved",
                    "policy": {"maxConcurrency": 2},
                    "tasks": [{"id": "task", "agentId": "worker"}]
                }),
            )
            .unwrap();
            let req = json!({"action": "resume", "revision": 1, "expectedSha": baseline, "idempotencyKey": "one"});
            assert!(claim(&conn, &sid, "run_base", &req).unwrap());
            save_run(&conn, "run_base", &json!({"sessionId": sid, "phase": "RUNNING", "threadIds": []})).unwrap();
            sid
        };

        let reopened = crate::db::open_database(&dir).unwrap().conn;
        let req = json!({"action": "resume", "revision": 1, "expectedSha": baseline, "idempotencyKey": "one"});
        assert!(!claim(&reopened, &sid, "run_base", &req).unwrap(), "duplicate claim survives subsequent save_run");
    }

    // TS: recovery-repository.test.ts — 非 Git 与旧快照仅供查看，缺失的审批证据不会在重启时补造
    #[tokio::test]
    async fn non_git_snapshot_has_no_approval_git_evidence_and_refuses_resume() {
        let root = util::test_dir("mt2a-non-git");
        let workspace = root.join("plain-folder");
        std::fs::create_dir_all(&workspace).unwrap();
        let db_dir = root.join("data");
        std::fs::create_dir_all(&db_dir).unwrap();
        let ws_key = workspace.to_string_lossy().into_owned();

        let mut conn = crate::db::open_database(&db_dir).unwrap().conn;
        let session = repo::create_session(
            &conn,
            repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
            &ws_key,
            "supervisor",
        )
        .unwrap();
        let sid = session["id"].as_str().unwrap().to_string();
        let approval = super::super::managed::approval_workspace(&ws_key).await.unwrap();
        let record = super::super::approve::run_record(
            &session,
            "supervisor",
            &sample_plan("non_git"),
            &Map::new(),
            approval,
            json!({"maxConcurrency": 2}),
        );
        let saved = save_run(&conn, "run_non_git", &record).unwrap();
        assert!(saved.get("originalSha").is_none());
        assert!(saved.get("repository").is_none());

        recover(&mut conn).unwrap();
        let after = get_run(&conn, "run_non_git").unwrap().unwrap();
        let err = claim(
            &conn,
            &sid,
            "run_non_git",
            &json!({
                "action": "resume",
                "revision": after["revision"],
                "expectedSha": "",
                "idempotencyKey": "run_non_git"
            }),
        )
        .unwrap_err();
        assert!(err.message.contains("审批依据"), "{}", err.message);
    }

    // TS: atomic-plan.test.ts — 同版并发审批只派发一次，重启保留批准时的快照且不重跑
    #[test]
    fn recovery_preserves_approved_plan_snapshot_fields() {
        let mut conn = db();
        let session = repo::list_sessions(&conn).unwrap()[0].clone();
        let policy = json!({"maxConcurrency": 3, "reviewRequired": true});
        let plan = sample_plan("plan_atomic");
        let record = super::super::approve::run_record(&session, "claude", &plan, &Map::new(), Map::new(), policy.clone());
        save_run(&conn, "run_atomic", &record).unwrap();

        assert_eq!(recover(&mut conn).unwrap(), 1);
        let run = get_run(&conn, "run_atomic").unwrap().unwrap();
        assert_eq!(run["phase"], "INTERRUPTED");
        assert_eq!(run["goal"], "实现测试目标");
        assert_eq!(run["policy"], policy);
        assert_eq!(run["disablePrerequisites"], true);
        assert_eq!(run["attachmentIds"], json!(["att_1"]));
        assert_eq!(run["tasks"], plan["proposedTasks"]);
    }
}
