//! The next stage of a staged plan (`offerNextPlanStage` of ops-receipts.ts): once a run of a plan
//! with remaining stages has merged or had nothing to merge, the next stage is proposed as a new
//! plan card that waits for approval and starts from the delivered commit.
//!
//! The card, its `stage_offers` row and the session status change in one transaction, so a stage
//! is offered at most once (the table's key is the session and the previous plan).

use std::collections::HashSet;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Map, Value, json};

use super::Overlay;
use super::graph::{self, GraphOptions};
use super::planned_by;
use super::plans::{agents_updated, display_name, emit, new_plan_id};
use super::store::{self, MessagePatch};
use crate::error::{ApiError, ApiResult};
use crate::logging;
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::repo;
use crate::server::Shared;

/// The plan payload fields copied from the finished stage, in `PlanPayload` order; each is copied
/// only when present, as the TypeScript spread of optional fields does.
const HEAD: [&str; 4] = ["originMessageId", "originalGoal", "attachmentIds", "disablePrerequisites"];
const THINKING: [&str; 6] = ["thinkingLevel", "thinkingMode", "complexityScore", "thinkingReason", "routingDecision", "workerRoutePreview"];

fn present(plan: &Value, key: &str) -> bool {
    plan.get(key).is_some_and(|v| !v.is_null())
}

/// The next stage's plan payload, or `None` when this plan has no stage to offer.
pub(super) fn next_payload(plan: &Value, plan_id: &str, sha: &str) -> Result<Option<Value>, &'static str> {
    let Some(stages) = plan["remainingStages"].as_array().filter(|s| !s.is_empty()) else { return Ok(None) };
    if plan["status"] != "APPROVED" || !plan["planningInfo"].is_object() {
        return Ok(None);
    }
    let next = stages[0].as_array().cloned().unwrap_or_default();
    let ids: HashSet<&str> = next.iter().filter_map(|t| t["id"].as_str()).collect();
    let tasks: Vec<Value> = next
        .iter()
        .map(|t| {
            let mut t = t.clone();
            if let Some(deps) = t.get("dependsOn").and_then(Value::as_array) {
                let kept: Vec<Value> = deps.iter().filter(|d| d.as_str().is_some_and(|d| ids.contains(d))).cloned().collect();
                t["dependsOn"] = json!(kept);
            }
            t
        })
        .collect();
    let strict = plan["graphVersion"] == 1;
    let tasks = graph::validate(&tasks, GraphOptions { strict, full_plan: false })?;
    let mut info = plan["planningInfo"].clone();
    info["stage"] = json!(info["stage"].as_f64().unwrap_or(1.0) as i64 + 1);
    let mut p = Map::new();
    p.insert("planId".into(), json!(new_plan_id()));
    p.insert("status".into(), json!("PENDING"));
    for key in HEAD {
        if present(plan, key) {
            p.insert(key.into(), plan[key].clone());
        }
    }
    if plan["graphVersion"].as_f64().is_some_and(|v| v != 0.0) {
        p.insert("graphVersion".into(), plan["graphVersion"].clone());
    }
    p.insert("planningInfo".into(), info);
    p.insert("remainingStages".into(), json!(stages[1..]));
    p.insert("previousStageSha".into(), json!(sha));
    p.insert("previousPlanId".into(), json!(plan_id));
    if plan["planningDiagnostics"].as_array().is_some_and(|d| !d.is_empty()) {
        p.insert("planningDiagnostics".into(), plan["planningDiagnostics"].clone());
    }
    if present(plan, "skillName") {
        p.insert("skillName".into(), plan["skillName"].clone());
    }
    if plan["prerequisiteSkills"].as_array().is_some_and(|s| !s.is_empty()) {
        p.insert("prerequisiteSkills".into(), plan["prerequisiteSkills"].clone());
    }
    p.insert("planMarkdown".into(), plan["planMarkdown"].clone());
    p.insert("proposedTasks".into(), json!(tasks));
    p.insert("revisionCount".into(), json!(0));
    p.insert("feedbackHistory".into(), json!([]));
    for key in THINKING {
        if present(plan, key) && plan[key] != "" {
            p.insert(key.into(), plan[key].clone());
        }
    }
    Ok(Some(Value::Object(p)))
}

/// Offers the next stage after run `run_id` delivered `sha`; failures are logged, as a failed offer
/// must not undo the finished run.
pub async fn offer_next(state: &Shared, session_id: &str, run_id: &str, sha: &str) {
    if sha.is_empty() || !run_id.starts_with("run_plan_") {
        return;
    }
    if let Err(e) = offer(state, session_id, &run_id[4..], sha).await {
        logging::warn("PLAN", "下一阶段方案未能生成", json!({"sessionId": session_id, "runId": run_id, "error": e}));
    }
}

/// Who wrote a plan, all its stages at once: the id and the name on its card.
type Author = (String, String);

/// What became of the next stage: its card with the session, and with the message that it has to be planned anew when it
/// has; or the message that says why there is none.
enum Offer {
    Card(Value, Option<Value>, Option<Value>),
    Refused(Value),
}

/// The next stage's plan, unless there is none or its card is there already. Only reads.
fn due(conn: &Connection, sid: &str, pid: &str, sha: &str) -> ApiResult<Option<(Value, Author)>> {
    let messages = repo::list_messages(conn, sid)?;
    let Some(card) = messages.iter().find(|m| m["planPayload"]["planId"] == pid) else {
        return Ok(None);
    };
    let text = |key: &str| card[key].as_str().unwrap_or_default().to_string();
    let author = (text("senderId"), text("senderName"));
    if messages.iter().any(|m| m["planPayload"]["previousPlanId"] == pid) {
        return Ok(None);
    }
    let next = next_payload(&card["planPayload"], pid, sha).map_err(|e| ApiError::conflict(e, None))?;
    Ok(next.map(|next| (next, author)))
}

async fn offer(state: &Shared, session_id: &str, plan_id: &str, sha: &str) -> Result<(), String> {
    let (sid, pid, sha) = (session_id.to_string(), plan_id.to_string(), sha.to_string());
    let Some(session) = state
        .db
        .call({
            let sid = sid.clone();
            move |conn| repo::get_session(conn, &sid)
        })
        .await
        .map_err(|e| e.message)?
    else {
        return Ok(());
    };
    let supervisor = session["supervisorAgentId"].as_str().unwrap_or_default().to_string();
    let agents = state.agents(Some(supervisor.clone())).await.unwrap_or_default();
    let supervisor_name = display_name(&agents, &supervisor);
    let (st, sup) = (state.clone(), supervisor.clone());
    let target = crate::local::work::card_target(state, session["workspacePath"].as_str().unwrap_or_default()).await;
    let offered = state
        .db
        .call(move |conn| {
            // Most plans have one stage: then no other process that writes is waited for.
            if due(&*conn.transaction_with_behavior(TransactionBehavior::Deferred)?, &sid, &pid, &sha)?.is_none() {
                return Ok(None);
            }
            let tx = conn.transaction()?;
            // Read again: the card may have come while this waited for the write lock.
            let Some((mut next, author)) = due(&tx, &sid, &pid, &sha)? else { return Ok(None) };
            // Somebody else may lead since the plan was written: its next stage is not theirs for that.
            let another = match repo::get_session(&tx, &sid)? {
                Some(now) => planned_by::another(&st, &tx, &now, &author.0),
                None => None,
            };
            let (author, named) = author;
            let author_name = if author == sup { supervisor_name } else { named };
            if let Some(next) = next.as_object_mut() {
                next.extend(target);
            }
            if let Some(origin) = next["originMessageId"].as_str() {
                let found = repo::get_message(&tx, origin)?;
                if !found.is_some_and(|m| m["sessionId"] == sid.as_str() && m["type"] == "USER_TEXT") {
                    return Err(ApiError::conflict("规划来源消息与当前会话不匹配", None));
                }
            }
            // The user has to see why no card follows: P1, or an organization nobody can read.
            if let Err(refused) = Applied::now(&tx).and_then(|org| supervise::permitted(&org, &agents, &sup)) {
                let text = format!("下一阶段的方案没有生成：{}", refused.message);
                let told = store::add_message(&tx, &sid, ("system", "组织架构"), "SYSTEM_EVENT", &text)?;
                tx.commit()?;
                return Ok(Some(Offer::Refused(told)));
            }
            tx.execute(
                "INSERT INTO stage_offers(session_id, previous_plan_id, next_plan_id) VALUES (?, ?, ?)",
                rusqlite::params![sid, pid, next["planId"].as_str().unwrap_or_default()],
            )?;
            let content = next["planMarkdown"].as_str().unwrap_or_default().to_string();
            let added = store::add_message(&tx, &sid, (&author, &author_name), "PLAN_APPROVAL_CARD", &content)?;
            let patch = MessagePatch {
                plan_payload: Some(next.clone()),
                skill_used: next["skillName"].as_str().map(|s| Some(s.to_string())),
                ..MessagePatch::default()
            };
            let message = store::update_message(&tx, added["id"].as_str().unwrap_or_default(), patch)?
                .ok_or_else(|| ApiError::conflict("保存方案失败", None))?;
            let session = store::set_status(&tx, &sid, "AWAITING_PLAN_APPROVAL", None)?;
            let told = another.map(|why| planned_by::tell(&tx, &sid, &why)).transpose()?;
            tx.commit()?;
            Ok(Some(Offer::Card(message, session, told)))
        })
        .await
        .map_err(|e| e.message)?;
    let (message, session, told) = match offered {
        Some(Offer::Card(message, session, told)) => (message, session, told),
        Some(Offer::Refused(told)) => {
            emit(state, "MESSAGE_ADDED", "message", told);
            return Ok(());
        }
        None => return Ok(()),
    };
    emit(state, "MESSAGE_ADDED", "message", message);
    if let Some(told) = told {
        emit(state, "MESSAGE_ADDED", "message", told);
    }
    state
        .orchestrator
        .set_overlay(&supervisor, Some(Overlay { status: "AWAITING_PLAN_APPROVAL", progress: 25, title: Some("等待方案确认".into()) }));
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    agents_updated(state, &supervisor).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, deps: &[&str]) -> Value {
        json!({"id": id, "agentId": "codex", "agentName": "codex", "title": id, "executionSpec": "写入", "targetFiles": [format!("src/{id}.ts")], "dependsOn": deps})
    }

    #[test]
    fn the_next_stage_keeps_the_plan_and_drops_finished_dependencies() {
        let plan = json!({
            "planId": "plan_aaaa1111", "status": "APPROVED", "originMessageId": "m1", "originalGoal": "做两阶段",
            "attachmentIds": [], "disablePrerequisites": false, "planningInfo": {"stage": 1, "attempts": []},
            "remainingStages": [[task("b", &["a"]), task("c", &["b"])], [task("d", &[])]],
            "planMarkdown": "## 方案", "proposedTasks": [task("a", &[])], "revisionCount": 2, "feedbackHistory": ["x"],
            "runId": "run_plan_aaaa1111", "thinkingLevel": "medium",
        });
        let next = next_payload(&plan, "plan_aaaa1111", "abc123").unwrap().unwrap();
        let keys: Vec<&str> = next.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "planId",
                "status",
                "originMessageId",
                "originalGoal",
                "attachmentIds",
                "disablePrerequisites",
                "planningInfo",
                "remainingStages",
                "previousStageSha",
                "previousPlanId",
                "planMarkdown",
                "proposedTasks",
                "revisionCount",
                "feedbackHistory",
                "thinkingLevel"
            ]
        );
        assert_eq!(next["status"], "PENDING");
        assert_eq!(next["planningInfo"]["stage"], 2);
        assert_eq!(next["previousStageSha"], "abc123");
        assert_eq!(next["previousPlanId"], "plan_aaaa1111");
        assert_eq!(next["remainingStages"], json!([[task("d", &[])]]));
        let tasks = next["proposedTasks"].as_array().unwrap();
        assert_eq!(tasks.iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["b", "c"]);
        assert!(tasks[0]["dependsOn"].as_array().is_none_or(Vec::is_empty));
        assert_eq!(tasks[1]["dependsOn"], json!(["b"]));
        assert_eq!(next["revisionCount"], 0);
        assert!(next.get("runId").is_none());
    }

    #[test]
    fn nothing_is_offered_without_a_remaining_stage_or_an_approved_plan() {
        let base = json!({"planId": "p", "status": "APPROVED", "planningInfo": {"stage": 1}, "remainingStages": [], "planMarkdown": "x"});
        assert!(next_payload(&base, "p", "s").unwrap().is_none());
        let mut pending = base.clone();
        pending["remainingStages"] = json!([[task("a", &[])]]);
        pending["status"] = json!("PENDING");
        assert!(next_payload(&pending, "p", "s").unwrap().is_none());
        pending["status"] = json!("APPROVED");
        pending.as_object_mut().unwrap().remove("planningInfo");
        assert!(next_payload(&pending, "p", "s").unwrap().is_none());
    }

    // TS: recovery-repository.test.ts — 两次写入同一前序方案的下一张卡，持久层拒绝第二张
    #[test]
    fn stage_offers_rejects_duplicate_previous_plan_id() {
        let dir = crate::util::test_dir("mt2a-stage-offers");
        let conn = crate::db::open_database(&dir).unwrap().conn;
        let session = repo::create_session(
            &conn,
            repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None },
            "/w",
            "supervisor",
        )
        .unwrap();
        let sid = session["id"].as_str().unwrap();

        conn.execute(
            "INSERT INTO stage_offers(session_id, previous_plan_id, next_plan_id) VALUES (?, ?, ?)",
            rusqlite::params![sid, "approved", "next1"],
        )
        .unwrap();
        let err = conn
            .execute(
                "INSERT INTO stage_offers(session_id, previous_plan_id, next_plan_id) VALUES (?, ?, ?)",
                rusqlite::params![sid, "approved", "next2"],
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("UNIQUE") || err.contains("PRIMARY KEY"), "{err}");

        let rows: Vec<String> = conn
            .prepare("SELECT next_plan_id FROM stage_offers WHERE session_id = ? AND previous_plan_id = ?")
            .unwrap()
            .query_map(rusqlite::params![sid, "approved"], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, ["next1"]);
    }
}
