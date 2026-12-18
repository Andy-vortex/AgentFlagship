//! Thread rows and managed-run snapshots in the database (`createThread`, `updateThread`,
//! `getManagedRun`, `saveManagedRun`, `recoverManagedRuns`, the recovery claims of
//! queries-runs.ts and repository.ts). Every function takes the connection of one `Db::call`, so a
//! caller can put several of them in one transaction.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::delivery;
use super::text::js_tail;
use crate::error::{ApiError, ApiResult};
use crate::{repo, util};

/// `MAX_PERSISTED_LOG_SNAPSHOT_CHARS`.
pub const LOG_SNAPSHOT_CHARS: usize = 16_000;

fn run_key(run_id: &str) -> String {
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
            target_files_json = ?, latest_line = ?, log_snapshot = ?, receipt_json = ?, attempt = ?,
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
pub fn save_run(conn: &Connection, run_id: &str, state: &Value) -> ApiResult<Value> {
    let previous = get_run(conn, run_id)?;
    let session = state["sessionId"].as_str().unwrap_or_default();
    if previous.as_ref().is_some_and(|p| p["sessionId"] != session) {
        return Err(ApiError::conflict("运行与会话不匹配", None));
    }
    let mut snapshot: Map<String, Value> = previous.as_ref().and_then(|p| p.as_object().cloned()).unwrap_or_default();
    if let Some(patch) = state.as_object() {
        for (k, v) in patch {
            snapshot.insert(k.clone(), v.clone());
        }
    }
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
    let snapshot = Value::Object(snapshot);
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

/// `recoverManagedRuns`, run once at start-up before any socket connects: runs that were preparing,
/// running, reviewing or publishing when the kernel stopped are marked interrupted, their open
/// threads failed, and the session told so. One transaction.
pub fn recover(conn: &mut Connection) -> ApiResult<usize> {
    let tx = conn.transaction()?;
    let mut count = 0;
    for run in repo::list_managed_runs(&tx, None)? {
        let phase = run["phase"].as_str().unwrap_or_default();
        let Some(run_id) = run["runId"].as_str().map(str::to_string) else { continue };
        if !["PREPARING", "RUNNING", "REVIEWING", "PUBLISHING"].contains(&phase) {
            continue;
        }
        let session_id = run["sessionId"].as_str().unwrap_or_default().to_string();
        let Some(session) = repo::get_session(&tx, &session_id)? else { continue };
        let cancelled = run["cancelled"] == true;
        for id in run["threadIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(thread) = get_thread(&tx, id)?
                && thread["sessionId"] == session_id.as_str()
                && thread["status"] != "FAILED"
                && thread["status"] != "DONE"
            {
                let line = if cancelled { "已取消，保留现场" } else { "执行中断，需核对候选，未自动重跑" };
                update_thread(&tx, id, &json!({"status": "FAILED", "latestLine": line}))?;
            }
        }
        let mut note = String::from(if cancelled {
            "本轮执行已取消，已保留现场。"
        } else {
            "本轮执行因重启而中断，未自动重跑。"
        });
        if let Some(b) = run["candidateBranch"].as_str().filter(|b| !b.is_empty()) {
            note.push_str(&format!("候选分支：{b}。"));
        }
        if let Some(p) = run["candidatePath"].as_str().filter(|p| !p.is_empty()) {
            note.push_str(&format!("候选工作树：{p}。"));
        }
        if phase == "PUBLISHING" {
            note.push_str("重启前有合入操作，请先核对实际 Git 提交。");
        }
        let mut next = run.clone();
        next["phase"] = json!("INTERRUPTED");
        next["interruptedPhase"] = json!(phase);
        next["summary"] = json!(note);
        save_run(&tx, &run_id, &next)?;
        if session["planStatus"] == "EXECUTING" {
            super::store::set_status(&tx, &session_id, "IDLE", None)?;
        }
        super::store::add_message(&tx, &session_id, ("system", "恢复检查"), "SYSTEM_EVENT", &note)?;
        count += 1;
    }
    tx.commit()?;
    Ok(count)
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
}
