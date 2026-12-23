//! Recovery actions (`confirmRecovery`, `settleRecoveredRun`, `reconcileRuns` of ops-recovery.ts,
//! `checkDelivery` of orchestrator.ts). Each stored transition is written in one transaction.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::delivery::has_review;
use super::dispatch::{DispatchOptions, ResumeRow, dispatch};
use super::git_run::{self, Base};
use super::managed::{TaskState, emit};
use super::recovery::{agents, assert_approved, assert_policy, inspect, verify_landed, visible};
use super::runs;
use crate::error::ApiError;
use crate::org::effective::{Way, stamp_ways};
use crate::repo;
use crate::server::Shared;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn key_ok(v: &Value) -> bool {
    v.as_str().is_some_and(|t| !t.is_empty() && t.encode_utf16().count() <= 160 && !t.trim().is_empty())
}

/// `readRecoveryRequest`: only the protocol's own fields and actions.
pub fn read_request(value: &Value) -> Result<Value, String> {
    let Some(map) = value.as_object() else { return Err("缺少恢复请求".into()) };
    let action = s(value, "action");
    let mut fields = vec!["action", "revision", "expectedSha", "idempotencyKey"];
    if action == "reassign" || action == "dismiss" {
        fields.push("taskId");
    }
    if action == "reassign" {
        fields.push("agentId");
    }
    let sha = value["expectedSha"].as_str();
    let sha_ok = sha.is_some_and(|x| {
        x.is_empty() || ((x.len() == 40 || x.len() == 64) && x.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    });
    // `Number.isSafeInteger(revision) && revision >= 0`.
    let revision_ok = value["revision"].as_f64().is_some_and(|r| r.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&r));
    if !["end", "prepare", "resume", "publish", "reassign", "dismiss"].contains(&action)
        || !revision_ok
        || !key_ok(&value["idempotencyKey"])
        || !sha_ok
        || (action == "reassign" && (!key_ok(&value["taskId"]) || !key_ok(&value["agentId"])))
        || (map.contains_key("taskId") && !key_ok(&value["taskId"]))
        || map.keys().any(|k| !fields.contains(&k.as_str()))
    {
        return Err("恢复操作或版本无效".into());
    }
    Ok(value.clone())
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::conflict(message, Some("RECOVERY_CONFLICT"))
}

fn has_action(preview: &Value, action: &str) -> bool {
    preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == action))
}

/// `confirmRecovery`.
pub async fn confirm(state: &Shared, session_id: &str, run_id: &str, value: &Value) -> Result<Value, ApiError> {
    let request = read_request(value).map_err(conflict)?;
    let duplicate = json!({"ok": true, "duplicate": true});
    let (sid, rid, req) = (session_id.to_string(), run_id.to_string(), request.clone());
    let (dup, run, session) = state
        .db
        .call(move |conn| {
            let (run, _, _, dup) = runs::inspect_claim(conn, &sid, &rid, &req)?;
            Ok((dup, run, repo::get_session(conn, &sid)?.unwrap_or(Value::Null)))
        })
        .await
        .map_err(|e| conflict(e.message))?;
    if dup {
        return Ok(duplicate);
    }
    if state.orchestrator.shutting_down() || !visible(state, &run) || run["workspaceKey"] != session["workspacePath"] {
        return Err(conflict("当前会话没有可操作的恢复记录"));
    }
    let active = run["phase"] == "RUNNING";
    let live = state.orchestrator.registry().run(run_id);
    let supervisor = s(&session, "supervisorAgentId").to_string();
    let roster = agents(state, &supervisor).await;
    let checked = inspect(state, &run, &roster, active).await.map_err(|e| conflict(e.message))?;
    let action = s(&request, "action").to_string();
    let task_id = s(&request, "taskId").to_string();
    let agent_id = s(&request, "agentId").to_string();
    let preview = &checked.preview;
    let integration = checked.integration.clone();
    if !has_action(preview, &action) {
        return Err(conflict(s(preview, "reason")));
    }
    let live_pending = async |task: &str| match &live {
        Some((r, _)) => r.lock().await.states.get(task) == Some(&TaskState::Pending),
        None => false,
    };
    if action == "reassign" {
        let suggestion = &preview["suggestion"];
        if suggestion["taskId"] != task_id.as_str()
            || !arr(&suggestion["alternatives"]).iter().any(|a| a["id"] == agent_id.as_str())
            || (active && !live_pending(&task_id).await)
        {
            return Err(conflict("该改派不符合当前任务或成员限制"));
        }
        if active {
            let candidate = match &live {
                Some((r, _)) => r.lock().await.integration.clone(),
                None => None,
            };
            let Some(candidate) = candidate else { return Err(conflict("候选尚未就绪")) };
            candidate.assert_ready().await.map_err(|e| conflict(e.to_string()))?;
        }
    }
    if action == "publish" && !has_review(&run) {
        return Err(conflict("验收依据不完整，请重新核对"));
    }
    if matches!(action.as_str(), "prepare" | "resume" | "publish")
        && let Some(i) = &integration
    {
        i.assert_ready().await.map_err(|e| conflict(e.to_string()))?;
    }
    let still_pending = if action == "reassign" && active { live_pending(&task_id).await } else { true };
    let (st, sid, rid, req, act) = (state.clone(), session_id.to_string(), run_id.to_string(), request.clone(), action.clone());
    let (tid, aid, roster_tx) = (task_id.clone(), agent_id.clone(), roster.clone());
    let expected_tx = s(&request, "expectedSha").to_string();
    let claimed = state
        .db
        .call(move |conn: &mut Connection| {
            let tx = conn.transaction()?;
            if !runs::claim(&tx, &sid, &rid, &req)? {
                return Ok(Ok(false));
            }
            let run = runs::get_run(&tx, &rid)?.unwrap_or(Value::Null);
            let result = claim_change(&st, &tx, &run, &act, &tid, &aid, &roster_tx, still_pending, &expected_tx);
            if result.is_ok() {
                tx.commit()?;
            }
            Ok(result.map(|_| true))
        })
        .await
        .map_err(|e| conflict(e.message))?
        .map_err(conflict)?;
    if !claimed {
        return Ok(duplicate);
    }
    if let Some((r, _)) = &live {
        let mut r = r.lock().await;
        if action == "dismiss" {
            r.evidence.insert("dismissed".into(), json!(true));
        }
        if action == "reassign" && active {
            r.locks.insert(task_id.clone(), json!(agent_id));
        }
    }
    if action == "reassign" && active {
        super::dispatch::schedule(state);
    }
    if action == "resume" || action == "prepare" {
        // `prepareLock`: only the `prepare` dispatch installs the locked packages for its review.
        match s(&run["preflight"], "lockHash") {
            lock if action == "prepare" => super::preflight::set_prepare_lock(run_id, lock),
            _ => super::preflight::clear_prepare_lock(run_id),
        }
        if let Err(e) = resume(state, session_id, run_id, &run, preview, integration.clone()).await {
            super::preflight::clear_prepare_lock(run_id);
            return Err(conflict(e));
        }
    }
    if action == "publish" {
        let Some(integration) = integration else { return Err(conflict("未合入，请重新核对目标工作区")) };
        let expected = s(&request, "expectedSha").to_string();
        let (merged, note) = integration.publish(&expected).await;
        let rid = run_id.to_string();
        if !merged {
            let mut back = run.clone();
            back["phase"] = json!("REVIEWED");
            back["publishIntent"] = json!(expected);
            back["settled"] = json!(true);
            let _ = state.db.call(move |conn| runs::save_run(conn, &rid, &back)).await;
            return Err(conflict(note.unwrap_or_else(|| "未合入，请重新核对目标工作区".into())));
        }
        let saved = state
            .db
            .call(move |conn| {
                let mut current = runs::get_run(conn, &rid)?.unwrap_or(Value::Null);
                current["phase"] = json!("PUBLISHED");
                runs::save_run(conn, &rid, &current)
            })
            .await
            .map_err(|e| conflict(e.message))?;
        settle(state, &saved, "主控验收通过，已确认合入目标工作区。").await;
        if let Err(e) = integration.close(false).await {
            crate::logging::warn("REVIEW", "候选工作树未清理", serde_json::json!({"error": e.to_string()}));
        }
    }
    let sid = session_id.to_string();
    if let Ok(Some(updated)) = state.db.call(move |conn| repo::get_session(conn, &sid)).await {
        emit(state, "SESSION_UPDATED", "session", updated);
    }
    Ok(json!({"ok": true, "duplicate": false}))
}

/// The stored change a claimed recovery makes, checked again inside the claim's transaction.
#[allow(clippy::too_many_arguments)]
fn claim_change(
    state: &Shared,
    conn: &Connection,
    run: &Value,
    action: &str,
    task_id: &str,
    agent_id: &str,
    roster: &[Value],
    pending: bool,
    expected: &str,
) -> Result<(), String> {
    if state.orchestrator.shutting_down() || !visible(state, run) {
        return Err("运行状态已变化".into());
    }
    if action != "end" && action != "dismiss" {
        assert_approved(conn, run)?;
        assert_policy(conn, run)?;
    }
    let locks = run["lockedAgentIds"].clone();
    let last_model = |task: &str| {
        arr(&run["attempts"]).into_iter().rfind(|a| a["taskId"] == task).and_then(|a| a["checkpoint"]["model"].as_str().map(str::to_string))
    };
    let mut next = run.clone();
    match action {
        "resume" => {
            for task in arr(&run["tasks"]) {
                let id = s(&task, "id");
                let agent = roster.iter().find(|a| a["id"] == locks[id]);
                if let Some(model) = last_model(id)
                    .filter(|_| arr(&run["attempts"]).iter().rev().find(|a| a["taskId"] == id).is_some_and(|a| a["checkpoint"].is_object()))
                    && !super::adjustment::can_resume_with(&task, agent, &model)
                {
                    return Err("接手成员或模型配置已变化，请重新核对".into());
                }
            }
            next["phase"] = json!("PREPARING");
            next["resumed"] = json!(true);
            next["settled"] = json!(false);
            next["feedbackId"] = json!("");
            next["publishIntent"] = json!("");
        }
        "reassign" => {
            let task = arr(&run["tasks"]).into_iter().find(|t| t["id"] == task_id);
            let locked = s(&locks, task_id).to_string();
            let fits = task.as_ref().is_some_and(|t| {
                !locked.is_empty()
                    && super::adjustment::alternatives(roster, &locked, t, last_model(task_id).as_deref())
                        .iter()
                        .any(|a| a["id"] == agent_id)
            });
            if !fits || !pending {
                return Err("改派成员或任务状态已变化".into());
            }
            next["lockedAgentIds"][task_id] = json!(agent_id);
            if let Some(next) = next.as_object_mut() {
                stamp_ways(next, [(task_id, Way::Recovery)]);
            }
        }
        "end" => {
            next["cancelled"] = json!(true);
            next["phase"] = json!("ENDED");
            next["summary"] = json!("已结束，保留原现场");
        }
        "dismiss" => next["dismissed"] = json!(true),
        "publish" => {
            next["phase"] = json!("PUBLISHING");
            next["publishIntent"] = json!(expected);
            next["feedbackId"] = json!("");
            next["settled"] = json!(false);
        }
        _ => {
            next["phase"] = json!("PREPARING");
            next["resumed"] = json!(true);
            next["settled"] = json!(false);
            next["feedbackId"] = json!("");
            next["publishIntent"] = json!("");
        }
    }
    runs::save_run(conn, s(run, "runId"), &next).map_err(|e| e.message)?;
    Ok(())
}

/// Dispatches a resumed run again from the inspected rows.
async fn resume(
    state: &Shared,
    session_id: &str,
    run_id: &str,
    run: &Value,
    preview: &Value,
    integration: Option<Arc<git_run::RunIntegration>>,
) -> Result<(), String> {
    let registry = state.orchestrator.registry();
    if registry.run(run_id).is_some_and(|(_, c)| c.feedback.load(Ordering::SeqCst)) {
        registry.remove(run_id);
    }
    let r = run.clone();
    let (tasks, attachments) = state.db.call(move |conn| Ok(assert_approved(conn, &r))).await.map_err(|e| e.message)??;
    let rows: Vec<ResumeRow> = arr(&preview["tasks"])
        .iter()
        .map(|row| ResumeRow {
            id: s(row, "id").into(),
            reuse: row["status"] == "reuse",
            attempts: row["attempts"].as_i64().unwrap_or(0),
            checkpoint: row["checkpoint"].is_object(),
            sha: row["sha"].as_str().map(str::to_string),
        })
        .collect();
    let locked = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let options = DispatchOptions {
        run_id: run_id.into(),
        attachments,
        locked,
        allow_auto_publish: false,
        level: None,
        recovery: Some((integration, rows)),
        disable_prerequisites: false,
        hold: None,
        way: None, // the record's
    };
    dispatch(state, session_id, &tasks, s(run, "goal"), options).await
}

/// `settleRecoveredRun`: records the feedback of a run whose result already landed.
pub async fn settle(state: &Shared, run: &Value, content: &str) -> bool {
    let run_id = s(run, "runId").to_string();
    let session_id = s(run, "sessionId").to_string();
    let phase = if run["phase"] == "NO_CHANGES" { "NO_CHANGES" } else { "PUBLISHED" };
    let (st, rid, sid, expected, text) = (state.clone(), run_id.clone(), session_id.clone(), run["revision"].clone(), content.to_string());
    let recorded = state
        .db
        .call(move |conn: &mut Connection| {
            let tx = conn.transaction()?;
            let Some(current) = runs::get_run(&tx, &rid)? else { return Ok(None) };
            if st.orchestrator.shutting_down()
                || current["cancelled"] == true
                || (current["settled"] == true && current["phase"] != "REVIEWED")
                || current["revision"] != expected
                || assert_approved(&tx, &current).is_err()
                || assert_policy(&tx, &current).is_err()
            {
                return Ok(None);
            }
            let message = if runs::truthy(&current["feedbackId"]) && current["phase"] != "REVIEWED" {
                None
            } else {
                let linked = arr(&current["threadIds"]).first().and_then(|t| t.as_str().map(str::to_string));
                let m = super::finish::add_linked(&tx, &sid, ("system", "恢复检查"), "EXECUTION_FEEDBACK", &text, linked.as_deref())?;
                Some(m)
            };
            let mut next = current.clone();
            next["phase"] = json!(phase);
            next["settled"] = json!(false);
            next["summary"] = json!(text);
            if phase == "PUBLISHED" {
                next["publishIntent"] = current["candidateSha"].clone();
            }
            if let Some(m) = &message {
                next["feedbackId"] = m["id"].clone();
            }
            runs::save_run(&tx, &rid, &next)?;
            tx.commit()?;
            Ok(Some(message))
        })
        .await;
    let Ok(Some(message)) = recorded else { return false };
    if let Some(m) = message {
        emit(state, "MESSAGE_ADDED", "message", m);
    }
    super::finish::recompute(state, &session_id, Some((&run_id, true))).await;
    // The session's status ends as the TypeScript kernel leaves it: an offered stage waits for approval.
    super::stages::offer_next(state, &session_id, &run_id, s(run, "candidateSha")).await;
    let held = state.orchestrator.registry().run(&run_id).is_some();
    let (rid, sid) = (run_id.clone(), session_id.clone());
    let updated = state
        .db
        .call(move |conn: &mut Connection| {
            let tx = conn.transaction()?;
            // After a restart there is no batch in memory: only the newest plan's run completes the session.
            if !held
                && repo::get_session(&tx, &sid)?.is_some_and(|s| s["planStatus"] == "IDLE")
                && repo::list_messages(&tx, &sid)?
                    .iter()
                    .rev()
                    .find(|m| m["planPayload"].is_object())
                    .is_some_and(|m| m["planPayload"]["runId"] == rid)
            {
                super::store::set_status(&tx, &sid, "COMPLETED", Some(100.0))?;
            }
            let mut session = None;
            if let Some(mut current) = runs::get_run(&tx, &rid)?
                && current["phase"] == phase
                && current["cancelled"] != true
            {
                current["settled"] = json!(true);
                runs::save_run(&tx, &rid, &current)?;
                session = repo::get_session(&tx, &sid)?;
            }
            tx.commit()?;
            Ok(session)
        })
        .await;
    if let Ok(Some(session)) = updated {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    true
}

/// `reconcileRuns`: only checks landed results and records missing feedback; starts no worker
/// and merges nothing.
pub async fn reconcile(state: &Shared) {
    let Ok(all) = state.db.call(|conn| repo::list_managed_runs(conn, None)).await else { return };
    for run in all {
        if run["cancelled"] == true
            || (run["settled"] == true && run["phase"] != "REVIEWED")
            || !runs::truthy(&run["planId"])
            || !runs::truthy(&run["runId"])
            || run["schemaVersion"] != 1
        {
            continue;
        }
        let phase = s(&run, "phase");
        let result: Result<(), String> = async {
            if phase == "NO_CHANGES" {
                let r = run.clone();
                let tasks = state.db.call(move |conn| Ok(assert_approved(conn, &r))).await.map_err(|e| e.message)??.0;
                let original = s(&run, "originalSha");
                let threads: Vec<Value> = {
                    let ids: Vec<String> =
                        arr(&run["attempts"]).iter().filter_map(|a| a["threadId"].as_str().map(str::to_string)).collect();
                    state
                        .db
                        .call(move |conn| ids.iter().map(|id| runs::get_thread(conn, id)).collect::<Result<Vec<_>, _>>())
                        .await
                        .map_err(|e| e.message)?
                        .into_iter()
                        .flatten()
                        .collect()
                };
                let receipt_of =
                    |id: &Value| threads.iter().find(|t| t["id"] == *id).map(|t| t["receipt"]["status"].clone()).unwrap_or(Value::Null);
                let unchanged = !original.is_empty()
                    && runs::truthy(&run["repository"])
                    && runs::truthy(&run["originalBranch"])
                    && run["candidateSha"] == original
                    && !tasks.iter().any(|task| {
                        let last = arr(&run["attempts"]).into_iter().rfind(|a| a["taskId"] == task["id"]).unwrap_or(Value::Null);
                        task["role"] == "implement"
                            || task["role"] == "docs"
                            || !runs::truthy(&last["exitedAt"])
                            || last["invalidated"] == true
                            || last["threadId"] != run["taskThreads"][s(task, "id")]
                            || last["after"] != original
                            || last["before"] != last["after"]
                            || last["input"] != last["after"]
                            || last["exitCode"] != 0
                            || last["receipt"] != "PASSED"
                            || receipt_of(&last["threadId"]) != "PASSED"
                    });
                if !unchanged {
                    return Ok(());
                }
                let base = Base {
                    workspace: s(&run, "workspace").into(),
                    repository: s(&run, "repository").into(),
                    original_branch: s(&run, "originalBranch").into(),
                    original_sha: original.into(),
                };
                if git_run::check_target(&base).await.map_err(|e| e.to_string())? == original {
                    settle(state, &run, "本轮结果已回传，无代码变更。").await;
                }
            } else if phase == "PUBLISHED"
                || (phase == "REVIEWED" && runs::truthy(&run["publishIntent"]))
                || (phase == "INTERRUPTED" && run["interruptedPhase"] == "PUBLISHING")
            {
                verify_landed(state, &run).await?;
                settle(state, &run, "原目标已包含验收结果，已核对提交并补记。").await;
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            crate::logging::warn("REVIEW", "重启核对未完成，保留原现场", serde_json::json!({"error": e.to_string()}));
        }
    }
}

/// `checkDelivery`: a read-only check that the target sits exactly on the reviewed commit.
pub async fn check_delivery(state: &Shared, session_id: &str, run_id: &str, input: &Value) -> Result<Value, String> {
    let fields = input.as_object();
    if !fields.is_some_and(|m| m.len() == 2 && m.contains_key("revision") && m.contains_key("candidate")) {
        return Err("核对参数不完整".into());
    }
    let rid = run_id.to_string();
    let run = state.db.call(move |conn| runs::get_run(conn, &rid)).await.map_err(|e| e.message)?;
    let Some(run) = run.filter(|r| {
        r["sessionId"] == session_id
            && r["candidateSha"] == input["candidate"]
            && r["cancelled"] != true
            && !state.orchestrator.shutting_down()
    }) else {
        return Err("候选已变化，请刷新".into());
    };
    if run["phase"] == "PUBLISHED" && run["settled"] == true && run["publishIntent"] == run["candidateSha"] && has_review(&run) {
        return Ok(json!({"ok": true, "duplicate": true}));
    }
    if run["revision"] != input["revision"]
        || !(run["phase"] == "REVIEWED" || (run["phase"] == "INTERRUPTED" && run["interruptedPhase"] == "PUBLISHING"))
    {
        return Err("状态已变化，请刷新".into());
    }
    verify_landed(state, &run).await?;
    let settled = settle(state, &run, "已核对：目标分支与验收提交完全一致，未执行合入或发布。").await;
    let rid = run_id.to_string();
    let latest = state.db.call(move |conn| runs::get_run(conn, &rid)).await.map_err(|e| e.message)?.unwrap_or(Value::Null);
    if latest["phase"] != "PUBLISHED" || latest["candidateSha"] != run["candidateSha"] {
        return Err("核对期间状态变化，请刷新".into());
    }
    Ok(json!({"ok": true, "duplicate": !settled}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovery_request_carries_only_the_protocol_fields() {
        let ok = json!({"action": "resume", "revision": 3, "expectedSha": "a".repeat(40), "idempotencyKey": "k1"});
        assert!(read_request(&ok).is_ok());
        assert!(read_request(&json!({"action": "end", "revision": 0, "expectedSha": "", "idempotencyKey": "k"})).is_ok());
        let reassign =
            json!({"action": "reassign", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "taskId": "t", "agentId": "a"});
        assert!(read_request(&reassign).is_ok());
        let refused = [
            json!(null),
            json!([]),
            json!({"action": "run", "revision": 1, "expectedSha": "", "idempotencyKey": "k"}),
            json!({"action": "end", "revision": -1, "expectedSha": "", "idempotencyKey": "k"}),
            json!({"action": "end", "revision": 1.5, "expectedSha": "", "idempotencyKey": "k"}),
            json!({"action": "end", "revision": 1, "expectedSha": "ABC", "idempotencyKey": "k"}),
            json!({"action": "end", "revision": 1, "expectedSha": "", "idempotencyKey": " "}),
            json!({"action": "end", "revision": 1, "expectedSha": "", "idempotencyKey": "k".repeat(161)}),
            json!({"action": "end", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "path": "/x"}),
            json!({"action": "resume", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "taskId": "t"}),
            json!({"action": "reassign", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "taskId": "t"}),
        ];
        for value in refused {
            assert!(read_request(&value).is_err(), "{value}");
        }
    }
}
