//! Recovery actions (`confirmRecovery`, `settleRecoveredRun`, `reconcileRuns` of ops-recovery.ts,
//! `checkDelivery` of orchestrator.ts). Each stored transition is written in one transaction.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::adjustment::alternatives;
use super::batch_review::MERGE_LEFT;
use super::carry_on;
use super::delivery::has_review;
use super::dispatch::{DispatchOptions, ResumeRow, dispatch};
use super::git_run::{self, Base, Merge};
use super::kept_refs;
use super::lineup::{self, Crew, Positions};
use super::managed::{TaskState, emit};
use super::position_limits;
use super::recovery::{
    agents, assert_approved, assert_policy, assert_policy_of_landed_at, inspect, stopped_removal, verify_landed, visible,
};
use super::still_allowed::refused_click;
use super::stopping::{self, Asked};
use super::{runs, shown, take_back};
use crate::error::ApiError;
use crate::local::conflict_view::{self, PreparedOverwrite};
use crate::local::publish::{self, Landing};
use crate::local::work::LOCAL_FOLDER;
use crate::local::{lost, settle, undo};
use crate::org::effective::{Code, Way, stamp_ways};
use crate::org::supervise::NOT_GIVEN;
use crate::org::unreadable;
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
    if matches!(action, "publish" | "overwrite" | "resume" | "reassign") {
        fields.push("shown");
    }
    if action == "overwrite" {
        fields.push("decisions");
    }
    let sha = value["expectedSha"].as_str();
    let sha_ok = sha.is_some_and(|x| {
        x.is_empty() || ((x.len() == 40 || x.len() == 64) && x.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    });
    // `Number.isSafeInteger(revision) && revision >= 0`.
    let revision_ok = value["revision"].as_f64().is_some_and(|r| r.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&r));
    if !["end", "prepare", "resume", "publish", "overwrite", "reassign", "dismiss"].contains(&action)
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

fn position_refused(message: impl Into<String>) -> ApiError {
    ApiError::conflict(message, Some(Code::AssignmentRefused.as_str()))
}

fn org_unread(code: Option<&'static str>, message: impl Into<String>) -> ApiError {
    match code {
        Some(code) => ApiError::conflict(message, Some(code)),
        None => conflict(message),
    }
}

/// Who may do each task of a run from a click on, and the tasks that are taken over by it (P9).
struct Agreed {
    routes: Value,
    handed_over: Vec<String>,
}

/// The lists of `run` after "go on" or "give it to somebody else", once the click was given to exactly them.
/// `held`: the task is on the card because a position holds it, and the member was offered for that.
fn agreed_routes(
    crew: &Crew,
    run: &Value,
    request: &Value,
    roster: &[Value],
    open_ids: &std::collections::HashSet<String>,
    held: bool,
) -> Result<Agreed, ApiError> {
    let sent = request["shown"].as_str();
    let mut routes = run["routes"].as_object().cloned().unwrap_or_default();
    if request["action"] == "resume" {
        let lists = lineup::resumed(crew, run);
        for (id, next) in &lists {
            if next.entries.is_empty()
                && open_ids.contains(id)
                && let Some(task) = arr(&run["tasks"]).into_iter().find(|t| t["id"] == id.as_str())
                && let Some(why) = lineup::halted(crew, run, &task)
            {
                return Err(match crew.positions.unread_info() {
                    Some((unread_why, code)) => org_unread(code, format!("现在继续不了。{unread_why}")),
                    None => position_refused(format!("现在继续不了：“{}”按组织架构不能派工。{why}", s(&task, "title"))),
                });
            }
        }
        shown::check_resume(run, &lists, sent)?;
        let handed_over = lineup::handed_over(crew, run, &lists);
        routes.extend(lists.into_iter().map(|(id, next)| (id, json!(next.entries))));
        Ok(Agreed { routes: Value::Object(routes), handed_over })
    } else {
        let (task_id, member) = (s(request, "taskId"), s(request, "agentId"));
        let locked = s(&run["lockedAgentIds"], task_id);
        let task = arr(&run["tasks"]).into_iter().find(|t| t["id"] == task_id);
        if task.is_some()
            && let Some((why, code)) = crew.positions.unread_info()
        {
            return Err(org_unread(code, not_reassigned(why)));
        }
        let task = task.filter(|t| {
            let others = alternatives(roster, locked, t, last_model(run, task_id).as_deref());
            (!locked.is_empty() && others.iter().any(|a| a["id"] == member))
                || held
                || lineup::stuck(crew, run, t).is_some_and(|m| m.iter().any(|id| id == member))
        });
        let Some(task) = task else { return Err(ApiError::conflict("改派成员或任务状态已变化", None)) };
        // On its own: a yes to nobody at all has a digest too.
        if let Some(why) = crew.against_member(&task, member, Way::Recovery) {
            return Err(position_refused(not_reassigned(&why)));
        }
        let entries = lineup::shown(&crew.takeover(&task, Some(member)));
        if held && entries.is_empty() {
            return Err(ApiError::conflict("改派成员或任务状态已变化", None));
        }
        shown::check_reassign(run, task_id, member, &entries, sent)?;
        routes.insert(task_id.into(), json!(entries));
        Ok(Agreed { routes: Value::Object(routes), handed_over: vec![task_id.into()] })
    }
}

fn not_reassigned(why: &str) -> String {
    format!("没有改派。{why}")
}

/// The model the last attempt of `task` broke off with.
fn last_model(run: &Value, task: &str) -> Option<String> {
    let last = arr(&run["attempts"]).into_iter().rfind(|a| a["taskId"] == task)?;
    last["checkpoint"]["model"].as_str().map(str::to_string)
}

fn has_action(preview: &Value, action: &str) -> bool {
    preview["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == action))
}

/// `confirmRecovery`.
pub async fn confirm(state: &Shared, session_id: &str, run_id: &str, value: &Value) -> Result<Value, ApiError> {
    stopping::on_behalf(Asked::now(state, session_id), carry_out(state, session_id, run_id, value)).await
}

async fn carry_out(state: &Shared, session_id: &str, run_id: &str, value: &Value) -> Result<Value, ApiError> {
    let request = read_request(value).map_err(conflict)?;
    // Validate `decisions` for `overwrite` BEFORE touching DB, lock, or disk.
    let overwrite_decisions =
        if s(&request, "action") == "overwrite" { Some(conflict_view::parse_overwrite_decisions(&request)?) } else { None };
    let duplicate = json!({"ok": true, "duplicate": true});
    // Before anything is read of the run. A merge or a write-back neither begins it nor gives it back, and can take long.
    let turn = match s(&request, "action") {
        "publish" | "overwrite" => None,
        _ => Some(take_back::alone(state, run_id).await),
    };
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
    // To give a run up needs nothing of git.
    if !matches!(s(&request, "action"), "end" | "dismiss") {
        crate::git_version::need(&state.data_dir).await.map_err(conflict)?;
    }
    // Before git is asked: it would only find no repository there.
    if !matches!(s(&request, "action"), "end" | "dismiss")
        && let Some(why) = stopped_removal(state, &run).await
    {
        return Err(conflict(why));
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
    if action == "reassign" {
        let suggestion = &preview["suggestion"];
        if let Some(refused) =
            arr(&suggestion["refused"]).into_iter().find(|r| suggestion["taskId"] == task_id.as_str() && r["id"] == agent_id.as_str())
        {
            return Err(position_refused(not_reassigned(s(&refused, "message"))));
        }
    }
    if !has_action(preview, &action) {
        if action == "resume"
            && let Some(why) = &checked.resume_refused
        {
            return Err(match &checked.unread {
                Some((_, code)) => org_unread(*code, why),
                None => position_refused(why),
            });
        }
        if action == "reassign"
            && let Some((why, code)) = &checked.unread
        {
            return Err(org_unread(*code, not_reassigned(why)));
        }
        return Err(conflict(s(preview, "reason")));
    }
    let live_pending = async |task: &str| match &live {
        Some((r, _)) => r.lock().await.states.get(task) == Some(&TaskState::Pending),
        None => false,
    };
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::Checked).await;
    // The end of the run is stored before its candidate is put in order: the click waits for that.
    if action == "resume"
        && !active
        && let Some((r, _)) = &live
    {
        drop(r.lock().await);
    }
    if action == "reassign" {
        let suggestion = &preview["suggestion"];
        if suggestion["taskId"] != task_id.as_str()
            || !arr(&suggestion["alternatives"]).iter().any(|a| a["id"] == agent_id.as_str())
            || (active && !live_pending(&task_id).await)
        {
            let refused =
                arr(&suggestion["refused"]).into_iter().find(|r| suggestion["taskId"] == task_id.as_str() && r["id"] == agent_id.as_str());
            return Err(conflict(refused.map_or("该改派不符合当前任务或成员限制".into(), |r| not_reassigned(s(&r, "message")))));
        }
        if active {
            let candidate = match &live {
                Some((r, _)) => r.lock().await.integration.clone(),
                None => None,
            };
            let Some(candidate) = candidate else { return Err(conflict("成员交回的版本还没准备好")) };
            candidate.assert_ready().await.map_err(|e| conflict(e.to_string()))?;
        }
    }
    let publishing = action == "publish" || action == "overwrite";
    if publishing && !has_review(&run) {
        return Err(conflict("验收依据不完整，请重新核对"));
    }
    // It goes on from the copy as it is; that something is wrong with the folder is not to be found out at its end.
    if matches!(action.as_str(), "prepare" | "resume") && run["targetKind"] == LOCAL_FOLDER {
        let known = crate::local::work::check_can_resume(state, s(&run, "workspaceKey")).await;
        known.map_err(|why| conflict(format!("{why}这一轮还停着的时候不能撤销，要撤销的话请先结束这一轮。")))?;
    }
    if (publishing || matches!(action.as_str(), "prepare" | "resume"))
        && let Some(i) = &integration
    {
        i.assert_ready().await.map_err(|e| conflict(e.to_string()))?;
    }
    // For `overwrite` on a local folder: check `revision`/`expectedSha`/`shown` (read-only) and then acquire the
    // project lock to run step 2.a–2.e BEFORE `runs::claim` so any rejection leaves the run record and disk untouched.
    let mut prepared_overwrite: Option<PreparedOverwrite> = if let Some(decisions) = overwrite_decisions.as_deref()
        && run["targetKind"] == LOCAL_FOLDER
    {
        let (st_ro, rid_ro, req_ro, delivered_ro) = (state.clone(), run_id.to_string(), request.clone(), checked.delivered.clone());
        state
            .db
            .call(move |conn| {
                let Some(before) = runs::get_run(conn, &rid_ro)? else {
                    return Err(conflict("找不到这一轮任务记录"));
                };
                if req_ro["revision"].as_i64() != Some(before["revision"].as_i64().unwrap_or(0)) {
                    return Err(conflict("恢复版本已变化，请刷新后重试"));
                }
                let expected = before["candidateSha"].as_str().or(before["originalSha"].as_str()).unwrap_or_default();
                if req_ro["expectedSha"].as_str() != Some(expected) {
                    return Err(conflict("预期提交已变化，请刷新后重试"));
                }
                let notices = position_limits::notices_for_publish(&st_ro, conn, &before, &delivered_ro)?;
                shown::check_write_back_with_notice(conn, &before, &notices, req_ro["shown"].as_str())?;
                Ok(())
            })
            .await?;
        Some(conflict_view::prepare_overwrite(state, session_id, run_id, s(&run, "workspaceKey"), decisions).await?)
    } else {
        None
    };
    // What its write-back has half written goes back first; a restart must not find it open and go on.
    // Not for an outdated click, which the claim refuses.
    let ending = action == "end" && run["targetKind"] == LOCAL_FOLDER && run["revision"] == request["revision"];
    let put_away = if ending { settle::before_end(state, &run).await.map_err(conflict)? } else { None };
    let write_back_then = put_away.as_ref().map(|p| p.record.clone());
    let still_pending = if action == "reassign" && active { live_pending(&task_id).await } else { true };
    let (st, sid, rid, req, act) = (state.clone(), session_id.to_string(), run_id.to_string(), request.clone(), action.clone());
    let (tid, aid, roster_tx) = (task_id.clone(), agent_id.clone(), roster.clone());
    let expected_tx = s(&request, "expectedSha").to_string();
    let asked = stopping::asked();
    let kept_now = if action == "end" { kept_refs::look(state, run_id, &run).await } else { Value::Null };
    // Offered for a task that is blocked: only a position does that.
    let held = arr(&preview["tasks"]).iter().any(|t| t["id"] == task_id.as_str() && t["status"] == "blocked");
    let open_ids: std::collections::HashSet<String> = arr(&preview["tasks"])
        .into_iter()
        .filter(|r| r["status"] != "reuse" || arr(&preview["continues"]["tasks"]).contains(&r["id"]))
        .map(|r| s(&r, "id").to_string())
        .collect();
    let delivered = checked.delivered.clone();
    let (claimed, said, routes) = state
        .db
        .call(move |conn: &mut Connection| {
            let tx = conn.transaction()?;
            let before = runs::get_run(&tx, &rid)?.unwrap_or(Value::Null);
            if !runs::claim(&tx, &sid, &rid, &req)? {
                return Ok(Ok((false, None, None)));
            }
            if publishing {
                let notices = position_limits::notices_for_publish(&st, &tx, &before, &delivered)?;
                if before["targetKind"] == LOCAL_FOLDER {
                    shown::check_write_back_with_notice(&tx, &before, &notices, req["shown"].as_str())?;
                } else {
                    shown::check_publish_git(&before, &notices, req["shown"].as_str())?;
                }
            }
            // In the claim's transaction: a stop looks for claimed merges after it has raised the epoch, so
            // it sees this one or this one is refused.
            if !matches!(act.as_str(), "end" | "dismiss") && asked.is_some_and(|a| a.overtaken(&st.orchestrator.registry().stops)) {
                return Ok(Err(stopping::NOT_STARTED.to_string()));
            }
            let run = runs::get_run(&tx, &rid)?.unwrap_or(Value::Null);
            // Who may go on is made again here, and only that is kept.
            let agreed = match act.as_str() {
                "resume" | "reassign" => {
                    let positions = Positions::of_run(&tx, &rid, &arr(&before["attempts"]));
                    let asked = lineup::asked_of(&before);
                    let crew = Crew::read(&st, &tx, s(&before, "supervisorId"), Some(&before["policy"]), asked, positions)?;
                    Some(agreed_routes(&crew, &before, &req, &roster_tx, &open_ids, held)?)
                }
                _ => None,
            };
            let mut run = run;
            if let Some(Agreed { routes, handed_over }) = &agreed {
                run["routes"] = routes.clone();
                if let Some(run) = run.as_object_mut().filter(|_| !handed_over.is_empty()) {
                    stamp_ways(run, handed_over.iter().map(|id| (id.as_str(), Way::Recovery)));
                }
            }
            let result = claim_change(&st, &tx, &run, &act, &tid, &aid, &roster_tx, still_pending, &expected_tx);
            let mut said = None;
            if result.is_ok() && act == "end" {
                let mut ended = runs::get_run(&tx, &rid)?.unwrap_or(Value::Null);
                let mut changed = false;
                if let Some(record) = write_back_then {
                    ended["summary"] = json!(format!("已结束。{}", s(&record, "message")));
                    ended["writeBack"] = record;
                    changed = true;
                }
                let kept_note = carry_on::kept_refs_note(&kept_now);
                if let Some(ref kept) = kept_note {
                    let prev = s(&ended, "summary").to_string();
                    ended["summary"] = json!(if prev.is_empty() { kept.clone() } else { format!("{prev}\n\n{kept}") });
                    changed = true;
                }
                if changed {
                    runs::save_run(&tx, &rid, &ended)?;
                }
                // The recovery list forgets the run now: the session says where the user's versions or kept commits are.
                let theirs = publish::said_of_theirs(&ended["writeBack"]);
                match (theirs, kept_note) {
                    (Some(theirs), Some(kept)) => {
                        let told = format!("这一轮已经结束。{theirs}\n\n{kept}");
                        said = Some(super::store::add_message(&tx, &sid, ("system", "写回"), "SYSTEM_EVENT", &told)?);
                    }
                    (Some(theirs), None) => {
                        let told = format!("这一轮已经结束。{theirs}");
                        said = Some(super::store::add_message(&tx, &sid, ("system", "写回"), "SYSTEM_EVENT", &told)?);
                    }
                    (None, Some(kept)) => {
                        let stays = if kept_refs::any_there(&kept_now) { "原现场与保留提交均未删除" } else { "原现场没有删除" };
                        let told = format!("这一轮已经结束，{stays}。\n\n{kept}");
                        said = Some(super::store::add_message(&tx, &sid, ("system", "保留现场"), "SYSTEM_EVENT", &told)?);
                    }
                    (None, None) => {}
                }
            }
            if result.is_ok() {
                tx.commit()?;
            }
            Ok(result.map(|_| (true, said, agreed.map(|a| a.routes))))
        })
        .await
        .map_err(|e| {
            if shown::is_refusal(&e)
                || matches!(e.code, Some(c) if c == Code::AssignmentRefused.as_str() || c == unreadable::CODE || c == unreadable::NOT_READ_CODE)
            {
                e
            } else {
                conflict(e.message)
            }
        })?
        .map_err(conflict)?;
    drop(put_away);
    if !claimed {
        return Ok(duplicate);
    }
    if let Some(message) = said {
        emit(state, "MESSAGE_ADDED", "message", message);
    }
    if let Some((r, _)) = &live {
        let mut r = r.lock().await;
        if action == "dismiss" {
            r.evidence.insert("dismissed".into(), json!(true));
        }
        if action == "reassign" && active {
            r.locks.insert(task_id.clone(), json!(agent_id));
            if let Some(routes) = routes {
                r.evidence.insert("routes".into(), routes);
            }
        }
    }
    if action == "reassign" && active {
        super::dispatch::schedule(state);
    }
    if let Some(turn) = turn.as_ref().filter(|_| action == "resume" || action == "prepare") {
        #[cfg(test)]
        state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::Claimed).await;
        #[cfg(test)]
        take_back::reach(state, super::wrap_up::At::GoingOn).await;
        // `prepareLock`: only the `prepare` dispatch installs the locked packages for its review.
        match s(&run["preflight"], "lockHash") {
            lock if action == "prepare" => super::preflight::set_prepare_lock(run_id, lock),
            _ => super::preflight::clear_prepare_lock(run_id),
        }
        if let Err(e) = resume(state, turn, &run, preview, integration.clone(), checked.unrecorded_head.as_deref()).await {
            super::preflight::clear_prepare_lock(run_id);
            return Err(conflict(not_begun(state, &run, e).await));
        }
    }
    if publishing && run["targetKind"] == LOCAL_FOLDER {
        write_back(state, run_id, &run, integration.as_deref(), prepared_overwrite.take()).await?;
    } else if publishing {
        let Some(integration) = integration else { return Err(conflict("未合入，请重新核对目标工作区")) };
        let expected = s(&request, "expectedSha").to_string();
        // The claim has asked for the grants, but what came after it may have waited.
        let steps = integration.steps().await;
        #[cfg(test)]
        let _ = super::still_allowed::hook::fire(state, s(&run, "workspaceKey"), run_id).await;
        let merge = match refused_click(state, &run, "请在恢复区再确认一次合入。").await {
            Some(refused) => Merge::Refused { why: refused.why, looked: false },
            None => integration.merge_in(&steps, &expected).await,
        };
        drop(steps);
        let left = merge.leaves();
        let (refused, note) = match merge {
            Merge::Merged { cut, aside } => {
                let cut = cut.map_or(String::new(), |why| format!("合并之后的步骤没有做完：{why}"));
                (None, format!("{aside}{cut}"))
            }
            Merge::Refused { why, .. } | Merge::ScopeRefused(why) => (Some(format!("没有合入。{why}")), String::new()),
            Merge::Half(why) => (Some(why), String::new()),
            Merge::Unknown { why, .. } => (Some(super::batch_review::unconfirmed(&why)), String::new()),
        };
        let rid = run_id.to_string();
        if let Some(why) = refused {
            let mut back = run.clone();
            if let Some(left) = left {
                back[MERGE_LEFT] = if left { json!(true) } else { Value::Null };
            }
            back["phase"] = json!("REVIEWED");
            back["publishIntent"] = json!(expected);
            back["settled"] = json!(true);
            let _ = state.db.call(move |conn| runs::save_run(conn, &rid, &back)).await;
            return Err(conflict(why));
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
        settle(state, &saved, &format!("主控验收通过，已确认合入目标工作区。{note}")).await;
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

/// The user's click on "write back" (or "use the member's version") for a claimed run on a local folder.
async fn write_back(
    state: &Shared,
    run_id: &str,
    run: &Value,
    integration: Option<&git_run::RunIntegration>,
    overwrite: Option<PreparedOverwrite>,
) -> Result<(), ApiError> {
    let landing = match integration {
        Some(integration) => {
            // The click has asked for the grants when it was claimed, and has waited for the project since. No
            // position is asked: those bind members, and this is the user's own act.
            let again = if publish::is_half(run) { "" } else { publish::AGAIN };
            publish::land(state, integration, run, overwrite, refused_click(state, run, again), || false).await
        }
        None => Landing::Waiting(publish::not_begun(run, "成员交回的版本已经不在了，请结束这一轮，重新派工。")),
    };
    let (record, done) = match landing {
        Landing::Done(record) => (record, true),
        Landing::Waiting(record) => (record, false),
        Landing::NotAllowed(refused) => (publish::not_allowed(run, refused.why), false),
    };
    // From the next lines on the user may click on the undo: it waits until the end is recorded.
    let turn = state.orchestrator.registry().wrap_ups.turn(run_id).await;
    let (rid, stored, intent) = (run_id.to_string(), record.clone(), run["candidateSha"].clone());
    let saved = state
        .db
        .call(move |conn| {
            let mut current = runs::get_run(conn, &rid)?.unwrap_or(Value::Null);
            current["phase"] = json!(if done { "PUBLISHED" } else { "REVIEWED" });
            current["writeBack"] = stored;
            if !done {
                current["publishIntent"] = intent;
                current["settled"] = json!(true);
            }
            runs::save_run(conn, &rid, &current)
        })
        .await;
    let message = s(&record, "message");
    if !done {
        let code = match s(&record, "state") {
            "conflict" => "WRITEBACK_CONFLICT",
            "busy" => "WRITEBACK_FILE_BUSY",
            _ => "WRITEBACK_FAILED",
        };
        return Err(ApiError::conflict(message, Some(code)));
    }
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::Stored).await;
    settle(state, &saved.map_err(|e| conflict(e.message))?, message).await;
    drop(turn);
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::PutAway).await;
    if let Some(integration) = integration
        && let Err(e) = integration.close(false).await
    {
        crate::logging::warn("REVIEW", "候选工作树未清理", serde_json::json!({"error": e.to_string()}));
    }
    Ok(())
}

/// After a restart: a result that is in the user's folder is brought into the copy and told, and so is an
/// undo. Nothing is written into the folder here.
async fn reconcile_local(state: &Shared, run: &Value) -> Result<(), String> {
    let mut now = run.clone();
    if run["writeBack"]["undo"][publish::COPY_BEHIND] == true {
        undo::record_after_restart(state, run).await?;
        let rid = s(run, "runId").to_string();
        now = state.db.call(move |conn| runs::get_run(conn, &rid)).await.map_err(|e| e.message)?.unwrap_or(Value::Null);
    }
    let run = &now;
    let record = &run["writeBack"];
    let landing = ["REVIEWED", "INTERRUPTED"].contains(&s(run, "phase"));
    if record["state"] != "written" || !(landing || run["phase"] == "PUBLISHED") || run["settled"] == true && !landing {
        return Ok(());
    }
    // Undone before the end of the run was recorded: the copy is past the result, and nothing is brought in again.
    if run["phase"] == "PUBLISHED" && record["undo"]["state"] == "undone" {
        settle(state, run, s(record, "message")).await;
        return Ok(());
    }
    if verify_landed(state, run).await.is_err() {
        let base = Base {
            workspace: s(run, "workspace").into(),
            repository: s(run, "repository").into(),
            original_branch: s(run, "originalBranch").into(),
            original_sha: s(run, "originalSha").into(),
        };
        let (path, branch, sha) = (Path::new(s(run, "candidatePath")), s(run, "candidateBranch"), s(run, "candidateSha"));
        let integration = git_run::RunIntegration::reconnect(&base, path, branch, sha).await.map_err(|e| e.to_string())?;
        // `land` finds the filed journal and only moves the copy.
        // Nobody is asked: this ends what the user had agreed to and what is in their folder by now. Whatever was
        // taken back since, the run would else never come to its end.
        match publish::land(state, &integration, run, None, async { None }, || false).await {
            Landing::Done(_) => {}
            Landing::Waiting(record) => return Err(s(&record, "message").into()),
            Landing::NotAllowed(refused) => return Err(refused.why),
        }
        let rid = s(run, "runId").to_string();
        let now = state.db.call(move |conn| runs::get_run(conn, &rid)).await.map_err(|e| e.message)?.unwrap_or(Value::Null);
        verify_landed(state, &now).await?;
        settle(state, &now, s(record, "message")).await;
        let _ = integration.close(false).await;
        return Ok(());
    }
    settle(state, run, s(record, "message")).await;
    Ok(())
}

/// `POST /api/sessions/{id}/deliveries/{runId}/undo`: the user takes a write-back back. With `leaveUndo`, the id of
/// an undo that could not be done, they decide instead that the folder stays as they were told it is.
pub async fn undo_write_back(state: &Shared, session_id: &str, run_id: &str, input: &Value) -> Result<Value, String> {
    let fields = input.as_object();
    let leaving = input["leaveUndo"].as_str();
    let known = if leaving.is_some() { 3 } else { 2 };
    if !fields.is_some_and(|m| m.len() == known && m.contains_key("revision") && m.contains_key("writeBackId")) {
        return Err("撤销参数不完整".into());
    }
    // What cannot be undone is refused at once. A click that counts may have to wait until the end of the
    // run is recorded, or for another click; then the run is looked at again.
    // While another click undoes the same, what was shown to this one is out of date by that click only.
    let undoing = to_undo(state, session_id, run_id, input, false).await?["writeBack"]["undo"]["state"] == "writing";
    let Some(_turn) = state.orchestrator.registry().wrap_ups.turn_of_click(run_id).await else {
        if undoing {
            return Err("还在撤销：上一次点的撤销等了半分钟还没有做完。这次点击没有另外动你的文件夹。请过一会儿再点一次撤销，看它的结果；一直这样的话，请重启程序。".into());
        }
        return Err("这次写回还在收尾，或者正在撤销，等了半分钟还没有完。这次点击没有动你的文件夹。请过一会儿刷新，再撤销一次；一直这样的话，请重启程序。".into());
    };
    let run = to_undo(state, session_id, run_id, input, undoing).await?;
    let record = &run["writeBack"];
    if record["undo"]["state"] == "undone" {
        return Ok(json!({"ok": true, "duplicate": true, "writeBack": publish::shown(record)}));
    }
    if let Some(undo_id) = leaving {
        // They decide on what they were shown, and on nothing newer.
        if !runs::shows_write_back(&run, &input["revision"]) {
            return Err("状态已变化，请刷新后再看一遍".into());
        }
        let record = lost::leave(state, &run, undo_id).await?;
        undo::tell(state, &run, &record).await;
        return Ok(json!({"ok": true, "duplicate": false, "writeBack": publish::shown(&record)}));
    }
    let record = undo::undo(state, &run).await?;
    undo::tell(state, &run, &record).await;
    Ok(json!({"ok": true, "duplicate": false, "writeBack": publish::shown(&record)}))
}

/// The run whose write-back `input` asks to take back, as it is now: undone already, being undone, or as it
/// was shown. `waited`: for another click on the same write-back, whose traces do not count.
async fn to_undo(state: &Shared, session_id: &str, run_id: &str, input: &Value, waited: bool) -> Result<Value, String> {
    let rid = run_id.to_string();
    let run = state.db.call(move |conn| runs::get_run(conn, &rid)).await.map_err(|e| e.message)?;
    let Some(run) = run.filter(|r| r["sessionId"] == session_id && r["targetKind"] == LOCAL_FOLDER && !state.orchestrator.shutting_down())
    else {
        return Err("没有可以撤销的写回，请刷新".into());
    };
    let record = &run["writeBack"];
    if !input["writeBackId"].is_string() || record["id"] != input["writeBackId"] || record["state"] != "written" {
        return Err("没有可以撤销的写回，请刷新".into());
    }
    let known = waited || !record["undo"].is_null() || runs::shows_write_back(&run, &input["revision"]);
    if record["undo"]["state"] != "undone" && !(publish::is_over(&run) && known) {
        return Err("状态已变化，请刷新".into());
    }
    Ok(run)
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
    let last_model = |task: &str| last_model(run, task);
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
            if super::recovery_state::blocked_for_command_consent(run) {
                let status = super::recovery_state::command_consent_status(conn, run).map_err(|e| e.message)?;
                if status.as_deref() != Some("approved") {
                    return Err("检查命令尚未允许，请先到设置里确认".into());
                }
                next["commandConsent"] = Value::Null;
                next["blockReason"] = Value::Null;
            }
            if carry_on::open(run) {
                // `run` has the lists of this click already.
                let stored = runs::get_run(conn, s(run, "runId")).map_err(|e| e.message)?;
                carry_on::claim(&mut next, stored.map_or(Value::Null, |r| r["routes"].clone()));
            }
            next["phase"] = json!("PREPARING");
            next["resumed"] = json!(true);
            next["settled"] = json!(false);
            next["feedbackId"] = json!("");
            next["publishIntent"] = json!("");
        }
        "reassign" => {
            if !pending {
                return Err("改派成员或任务状态已变化".into());
            }
            next["lockedAgentIds"][task_id] = json!(agent_id);
        }
        "end" => {
            next["cancelled"] = json!(true);
            next["phase"] = json!("ENDED");
            next["summary"] = json!("已结束，保留原现场");
        }
        "dismiss" => next["dismissed"] = json!(true),
        "publish" | "overwrite" => {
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

/// A click was stored, and then nothing could be started: `run` is again what it was before. What is told.
async fn not_begun(state: &Shared, run: &Value, why: String) -> String {
    let (before, rid) = (run.clone(), s(run, "runId").to_string());
    // What the organization refuses with is a sentence of its own already.
    let told = why.strip_prefix(NOT_GIVEN).unwrap_or(&why).trim_end_matches('。').to_string();
    let stored = state
        .db
        .call(move |conn: &mut Connection| {
            let tx = conn.transaction()?;
            let Some(mut now) = runs::get_run(&tx, &rid)?.filter(|now| ["PREPARING", "RUNNING"].contains(&s(now, "phase"))) else {
                return Ok(()); // told already
            };
            if now[carry_on::CONTINUED].is_object() {
                runs::mark_unstarted(&tx, &rid, &format!("没有开始：{told}。"))?;
            } else {
                for key in ["phase", "settled", "resumed", "feedbackId", "publishIntent", "commandConsent", "blockReason"] {
                    now[key] = before[key].clone();
                }
                runs::save_run(&tx, &rid, &now)?;
            }
            Ok(tx.commit()?)
        })
        .await;
    match stored {
        Ok(()) => {
            let sid = s(run, "sessionId").to_string();
            if let Ok(Some(session)) = state.db.call(move |conn| repo::get_session(conn, &sid)).await {
                emit(state, "SESSION_UPDATED", "session", session);
            }
            why
        }
        Err(e) => {
            crate::logging::error("RUN", "没有开始的运行未能放回", json!({"runId": run["runId"], "error": e.message}));
            format!("{why}。没有派工，但记录没能改回来：重启程序以后，它会带着原来的交付回到恢复区")
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecollectPoint {
    AfterStageBeforeDb,
    AfterDbBeforeCleanup,
}

#[cfg(test)]
static RECOLLECT_FAULTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(String, String), RecollectPoint>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) fn inject_recollect_fault(session_id: &str, task_id: &str, fault: Option<RecollectPoint>) {
    let mut guard = RECOLLECT_FAULTS.lock().unwrap_or_else(|p| p.into_inner());
    let key = (session_id.to_string(), task_id.to_string());
    match fault {
        Some(point) => {
            guard.insert(key, point);
        }
        None => {
            guard.remove(&key);
        }
    }
}

#[cfg(test)]
fn take_recollect_fault(session_id: &str, point: RecollectPoint, task_id: &str) -> Result<(), String> {
    let mut guard = RECOLLECT_FAULTS.lock().unwrap_or_else(|p| p.into_inner());
    let key = (session_id.to_string(), task_id.to_string());
    if guard.get(&key) == Some(&point) {
        guard.remove(&key);
        return Err(format!("注入故障：{point:?}"));
    }
    Ok(())
}

/// Dispatches a resumed run again from the inspected rows.
async fn resume(
    state: &Shared,
    turn: &take_back::Turn,
    run: &Value,
    preview: &Value,
    integration: Option<Arc<git_run::RunIntegration>>,
    unrecorded_head: Option<&str>,
) -> Result<(), String> {
    let (session_id, run_id) = (s(run, "sessionId"), s(run, "runId"));
    let registry = state.orchestrator.registry();
    if registry.run(run_id).is_some_and(|(_, c)| c.feedback.load(Ordering::SeqCst)) {
        registry.remove(run_id);
    }
    let r = run.clone();
    let (tasks, attachments) = state.db.call(move |conn| Ok(assert_approved(conn, &r))).await.map_err(|e| e.message)??;
    let locked = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let mut rows: Vec<ResumeRow> = arr(&preview["tasks"])
        .iter()
        .map(|row| {
            let again = arr(&preview["continues"]["tasks"]).contains(&row["id"]);
            ResumeRow {
                id: s(row, "id").into(),
                reuse: row["status"] == "reuse" && !again,
                attempts: row["attempts"].as_i64().unwrap_or(0),
                checkpoint: row["checkpoint"].is_object(),
                sha: row["sha"].as_str().filter(|_| !again).map(str::to_string),
                why: if again { carry_on::why(run, s(row, "id")) } else { None },
            }
        })
        .collect();
    // Before putting anything new into the candidate, align the candidate branch back to the DB's
    // `candidateSha` if an interrupted recollect left an unrecorded commit ahead of it.
    if let Some(integ) = integration.as_ref() {
        let recorded_sha = s(run, "candidateSha");
        let actual_sha = integ.source_ref().await;
        if !recorded_sha.is_empty() && actual_sha != recorded_sha {
            let Some(verified_head) = unrecorded_head.filter(|h| *h == actual_sha.as_str()) else {
                return Err("存放成果的工作目录在上次收进成果以后又变过了".into());
            };
            integ.rewind_unrecorded(verified_head, recorded_sha).await.map_err(|e| e.to_string())?;
        }
    }
    // Re-collect deliveries that were refused by position at stage time once the position has been relaxed.
    if let Some(integ) = integration.as_ref().filter(|_| !carry_on::open(run)) {
        for row in &mut rows {
            if row.reuse {
                continue;
            }
            let Some(task) = tasks.iter().find(|t| t["id"] == row.id.as_str()) else { continue };
            let Some(attempt) = arr(&run["attempts"]).into_iter().rfind(|a| a["taskId"] == row.id.as_str()) else { continue };
            let same_member = locked.get(&row.id).and_then(Value::as_str).is_none_or(|l| l.is_empty() || l == s(&attempt, "agentId"));
            let path = s(&attempt, "path");
            if !attempt[position_limits::REFUSED].is_object()
                || attempt["after"].is_string()
                || !same_member
                || path.is_empty()
                || !Path::new(path).is_dir()
            {
                continue;
            }
            let (staged, ctx) = position_limits::recollect(state, run, integ, task, &attempt).await?;
            let (rid, aid, tid, sha, before, files) = (
                run_id.to_string(),
                s(&attempt, "id").to_string(),
                s(&attempt, "threadId").to_string(),
                staged.sha.clone(),
                staged.before.clone(),
                staged.files.clone(),
            );
            #[cfg(test)]
            let (fault_sid, fault_tid) = (session_id.to_string(), row.id.clone());
            let stored = state
                .db
                .call(move |conn: &mut Connection| {
                    let tx = conn.transaction()?;
                    let mut current = runs::get_run(&tx, &rid)?.unwrap_or(Value::Null);
                    if let Some(a) = current["attempts"].as_array_mut().and_then(|l| l.iter_mut().find(|a| a["id"] == aid.as_str())) {
                        a["receipt"] = json!("PASSED");
                        a["fileCount"] = json!(files.len());
                        a["files"] = json!(files.iter().take(64).map(|f| super::text::js_head(f, 400).to_string()).collect::<Vec<_>>());
                        a["before"] = json!(before);
                        a["after"] = json!(sha);
                        a.as_object_mut().map(|m| m.remove(position_limits::REFUSED));
                    }
                    current["candidateSha"] = json!(sha);
                    runs::save_run(&tx, &rid, &current)?;
                    if !tid.is_empty() {
                        let summary = "职位限制已放宽，已重新收下保留的工作目录内容。";
                        let mut receipt = runs::get_thread(&tx, &tid)?.map(|t| t["receipt"].clone()).unwrap_or_else(|| json!({}));
                        receipt["status"] = json!("PASSED");
                        receipt["summary"] = json!(summary);
                        runs::update_thread(
                            &tx,
                            &tid,
                            &json!({"status": "DONE", "progress": 100, "latestLine": summary, "receipt": receipt}),
                        )?;
                    }
                    #[cfg(test)]
                    take_recollect_fault(&fault_sid, RecollectPoint::AfterStageBeforeDb, &fault_tid)
                        .map_err(|m| ApiError::conflict(m, None))?;
                    tx.commit()?;
                    Ok(())
                })
                .await;
            stored.map_err(|e| e.message)?;
            row.reuse = true;
            row.sha = Some(staged.sha);
            #[cfg(test)]
            take_recollect_fault(session_id, RecollectPoint::AfterDbBeforeCleanup, &row.id)?;
            position_limits::cleanup_recollected(state, &ctx).await;
        }
    }
    // What waits stays as it is: a "go on" works on a candidate of its own.
    let fork = match &integration {
        Some(waits) if carry_on::open(run) => {
            // Nobody was started and what waits is as it was; a click may come again.
            let made = waits.fork(run_id).await;
            Some(Arc::new(made.map_err(|e| super::dispatch::no_candidate(&e))?))
        }
        _ => None,
    };
    #[cfg(test)]
    registry.wrap_ups.reach(super::wrap_up::At::Forked).await;
    let options = DispatchOptions {
        run_id: run_id.into(),
        attachments,
        locked,
        allow_auto_publish: false,
        level: None,
        recovery: Some((fork.clone().or(integration), rows)),
        disable_prerequisites: false,
        hold: None,
        way: None, // the record's
        unasked: false,
        turn: Some(turn.clone()),
        caller: stopping::Caller::Sync,
        notice: None,
    };
    let begun = dispatch(state, session_id, &tasks, s(run, "goal"), options).await;
    if let (Err(_), Some(fork)) = (&begun, fork)
        && let Err(e) = fork.close(false).await
    {
        crate::logging::warn("REVIEW", "续做的候选工作树未清理", json!({"error": e.to_string()}));
    }
    match begun {
        // No member was started, and the record still has the card: it could not be put back before. A "go on" has none:
        // somebody worked for its run.
        Err(why) if run[take_back::CARD_BEFORE].is_object() && take_back::never_began(run) => {
            Err(take_back::take_back(state, turn, s(run, "workspaceKey"), &why).await)
        }
        begun => begun,
    }
}

/// `settleRecoveredRun`: records the feedback of a run whose result already landed.
pub async fn settle(state: &Shared, run: &Value, content: &str) -> bool {
    let run_id = s(run, "runId").to_string();
    let session_id = s(run, "sessionId").to_string();
    let phase = if run["phase"] == "NO_CHANGES" { "NO_CHANGES" } else { "PUBLISHED" };
    let mut text = content.to_string();
    if super::delivery::unfinished_of(run).is_some() {
        text.push_str("\n\n⚠️ 有成员因为账号的用量或付款问题停下了，这个结果可能没做完。");
    }
    // Nothing was merged: they stay, and are told again with what replaces the summary.
    if phase == "NO_CHANGES"
        && let Some(kept) = carry_on::kept_refs_note(&kept_refs::look(state, &run_id, run).await)
    {
        text.push_str(&format!("\n\n{kept}"));
    }
    let (st, rid, sid, expected) = (state.clone(), run_id.clone(), session_id.clone(), run["revision"].clone());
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
                || assert_policy_of_landed_at(&st.data_dir, &tx, &current).is_err()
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
                next[MERGE_LEFT] = Value::Null;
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
    let ws = s(run, "workspace");
    if phase == "PUBLISHED" && !ws.is_empty() {
        kept_refs::merged(state, &session_id, &run_id, Path::new(ws)).await;
    }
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
            || (run["settled"] == true && run["phase"] != "REVIEWED" && run["writeBack"]["undo"][publish::COPY_BEHIND] != true)
            || !runs::truthy(&run["planId"])
            || !runs::truthy(&run["runId"])
            || run["schemaVersion"] != 1
        {
            continue;
        }
        let phase = s(&run, "phase");
        if run["targetKind"] == LOCAL_FOLDER && phase != "NO_CHANGES" {
            if let Err(e) = reconcile_local(state, &run).await {
                crate::logging::warn("LOCAL", "重启后写回的收尾没有完成，保留原现场", serde_json::json!({"run": run["runId"], "error": e}));
            }
            continue;
        }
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
                let held = verify_landed(state, &run).await?;
                settle(state, &run, &format!("原目标已包含验收结果，已核对提交并补记。{}", held.told())).await;
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            crate::logging::warn("REVIEW", "重启核对未完成，保留原现场", serde_json::json!({"error": e.to_string()}));
        }
    }
}

/// `checkDelivery`: a read-only check that the target has the reviewed commit.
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
        return Err("成员交回的版本已变化，请刷新".into());
    };
    if run["phase"] == "PUBLISHED" && run["settled"] == true && run["publishIntent"] == run["candidateSha"] && has_review(&run) {
        return Ok(json!({"ok": true, "duplicate": true}));
    }
    if run["revision"] != input["revision"]
        || !(run["phase"] == "REVIEWED" || (run["phase"] == "INTERRUPTED" && run["interruptedPhase"] == "PUBLISHING"))
    {
        return Err("状态已变化，请刷新".into());
    }
    let held = verify_landed(state, &run).await?;
    let found = if held.ahead { "目标分支里有验收过的提交" } else { "目标分支与验收提交完全一致" };
    let settled = settle(state, &run, &format!("已核对：{found}，未执行合入或发布。{}", held.told())).await;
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
        let overwrite = json!({
            "action": "overwrite",
            "revision": 1,
            "expectedSha": "",
            "idempotencyKey": "k",
            "decisions": [{"path": "a.txt", "choice": "keepMine"}]
        });
        assert!(read_request(&overwrite).is_ok());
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
            json!({"action": "publish", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "decisions": []}),
            json!({"action": "end", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "decisions": []}),
            json!({"action": "resume", "revision": 1, "expectedSha": "", "idempotencyKey": "k", "decisions": []}),
        ];
        for value in refused {
            assert!(read_request(&value).is_err(), "{value}");
        }
    }

    #[test]
    fn agreed_routes_tells_org_not_read_like_limits_code() {
        let busy = unreadable::refused(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None));
        assert_eq!((busy.status, busy.code), (axum::http::StatusCode::CONFLICT, Some(unreadable::NOT_READ_CODE)));
        let positions = Positions::unread(&busy);
        let crew = Crew {
            supervisor: "claude".into(),
            agents: vec![
                json!({"id": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": "/bin/c", "roleTag": ""}),
                json!({"id": "qwen", "displayName": "Qwen", "kind": "cli", "installed": true, "executablePath": "/bin/q", "roleTag": ""}),
            ],
            providers: vec![],
            policy: json!({}),
            asked: None,
            positions,
        };
        let task = json!({"id": "t1", "title": "改 a", "agentId": "kimi", "role": "implement", "writeScope": ["a.txt"]});
        let limits = crew.limits(std::slice::from_ref(&task), &serde_json::Map::new());
        assert_eq!(limits.code(), unreadable::NOT_READ_CODE);

        let run = json!({
            "sessionId": "s", "runId": "r", "goal": "g", "candidateSha": "abc",
            "tasks": [task], "lockedAgentIds": {"t1": "kimi"}, "routes": {}, "attempts": []
        });
        let open: std::collections::HashSet<String> = ["t1".into()].into_iter().collect();

        let resume_req = json!({"action": "resume", "shown": "x"});
        let no_resume = agreed_routes(&crew, &run, &resume_req, &crew.agents, &open, false).err().unwrap();
        assert_eq!((no_resume.status, no_resume.code), (axum::http::StatusCode::CONFLICT, Some(limits.code())), "{}", no_resume.message);
        assert!(no_resume.message.contains("没有读到") && !no_resume.message.contains("按组织架构不能派工"), "{}", no_resume.message);

        let reassign_req = json!({"action": "reassign", "taskId": "t1", "agentId": "qwen", "shown": "x"});
        let no_reassign = agreed_routes(&crew, &run, &reassign_req, &crew.agents, &open, false).err().unwrap();
        assert_eq!(
            (no_reassign.status, no_reassign.code),
            (axum::http::StatusCode::CONFLICT, Some(limits.code())),
            "{}",
            no_reassign.message
        );
        assert!(no_reassign.message.contains("没有读到"), "{}", no_reassign.message);
    }

    #[test]
    fn agreed_routes_tells_recovery_conflict_when_unread_has_no_code() {
        let db_err = ApiError::from(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR), None));
        assert_ne!(db_err.status, axum::http::StatusCode::CONFLICT);
        let positions = Positions::unread(&db_err);
        let (unread_why, unread_code) = positions.unread_info().expect("unread_info should be set");
        assert_eq!(unread_code, None);
        let unread_why = unread_why.to_string();

        let crew = Crew {
            supervisor: "claude".into(),
            agents: vec![
                json!({"id": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": "/bin/c", "roleTag": ""}),
                json!({"id": "qwen", "displayName": "Qwen", "kind": "cli", "installed": true, "executablePath": "/bin/q", "roleTag": ""}),
            ],
            providers: vec![],
            policy: json!({}),
            asked: None,
            positions,
        };
        let task = json!({"id": "t1", "title": "改 a", "agentId": "kimi", "role": "implement", "writeScope": ["a.txt"]});
        let run = json!({
            "sessionId": "s", "runId": "r", "goal": "g", "candidateSha": "abc",
            "tasks": [task], "lockedAgentIds": {"t1": "kimi"}, "routes": {}, "attempts": []
        });
        let open: std::collections::HashSet<String> = ["t1".into()].into_iter().collect();

        let resume_req = json!({"action": "resume", "shown": "x"});
        let no_resume = agreed_routes(&crew, &run, &resume_req, &crew.agents, &open, false).err().unwrap();
        assert_ne!(no_resume.code, Some(Code::AssignmentRefused.as_str()), "{}", no_resume.message);
        assert_eq!(
            (no_resume.status, no_resume.code),
            (axum::http::StatusCode::CONFLICT, Some("RECOVERY_CONFLICT")),
            "{}",
            no_resume.message
        );
        assert!(no_resume.message.starts_with("现在继续不了。") && no_resume.message.contains(&unread_why), "{}", no_resume.message);

        let reassign_req = json!({"action": "reassign", "taskId": "t1", "agentId": "qwen", "shown": "x"});
        let no_reassign = agreed_routes(&crew, &run, &reassign_req, &crew.agents, &open, false).err().unwrap();
        assert_ne!(no_reassign.code, Some(Code::AssignmentRefused.as_str()), "{}", no_reassign.message);
        assert_eq!(
            (no_reassign.status, no_reassign.code),
            (axum::http::StatusCode::CONFLICT, Some("RECOVERY_CONFLICT")),
            "{}",
            no_reassign.message
        );
        assert!(no_reassign.message.starts_with("没有改派。") && no_reassign.message.contains(&unread_why), "{}", no_reassign.message);
    }

    /// R7MR5 #6: Direct test of `resume()`'s candidate-head verification gate before `rewind_unrecorded`.
    /// Through the public API (`confirm` -> `carry_out`), `inspect()` already rejects an unverified candidate head
    /// with 409 before `resume()` is reached; this unit test pins the defense-in-depth gate inside `resume()` directly.
    #[tokio::test(flavor = "multi_thread")]
    async fn r7mr5_resume_refuses_unverified_candidate_head() {
        use crate::orchestrator::position_accept_tests::Env;
        use crate::orchestrator::recovery_matrix_tests::git;

        let mut e = Env::new().await;
        let base_sha = git(&e.f.workspace, &["rev-parse", "HEAD"]);
        let tasks = json!([
            {"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex",
             "executionSpec": "写 a1.txt", "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"],
             "acceptanceCriteria": ["有文件"], "dependsOn": []}
        ]);
        let payload = json!({
            "planId": "p1",
            "runId": "run_p1",
            "status": "APPROVED",
            "revisionCount": 0,
            "originMessageId": "u1",
            "originalGoal": "写文件",
            "attachmentIds": [],
            "disablePrerequisites": true,
            "planMarkdown": "方案",
            "proposedTasks": tasks,
            "graphVersion": 1,
            "thinkingLevel": "medium",
            "thinkingMode": "auto",
        });
        let sid = e.f.session_id.clone();
        let session = e
            .state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                     VALUES ('m1', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                    rusqlite::params![sid, payload.to_string()],
                )?;
                repo::get_session(conn, &sid)
            })
            .await
            .unwrap()
            .unwrap();

        // Open a real candidate integration and advance it by one unrecorded commit so actual_sha != recorded_sha.
        let integ = Arc::new(git_run::RunIntegration::open(&e.f.workspace, "run_p1").await.unwrap());
        let child = crate::worktree::Worktrees::new(&e.f.data_dir)
            .prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "t1", Some(&base_sha))
            .await
            .unwrap();
        std::fs::write(child.execution_path.join("a1.txt"), "staged\n").unwrap();
        let staged = integ.stage(&child, &base_sha, None, None).await.unwrap();
        let actual_sha = staged.sha.clone();
        assert_ne!(actual_sha, base_sha);

        let run = json!({
            "schemaVersion": 1,
            "runId": "run_p1",
            "sessionId": e.f.session_id,
            "planId": "p1",
            "planMessageId": "m1",
            "revisionCount": 0,
            "goal": "写文件",
            "attachmentIds": [],
            "disablePrerequisites": true,
            "allowAutoPublish": true,
            "policy": {},
            "supervisorId": session["supervisorAgentId"],
            "workspace": e.f.workspace.to_string_lossy(),
            "workspaceKey": session["workspacePath"],
            "candidateSha": base_sha,
            "originalSha": base_sha,
            "tasks": tasks,
            "lockedAgentIds": {"a1": "codex"},
            "attempts": [],
        });
        let preview = json!({"tasks": [{"id": "a1", "status": "retry", "attempts": 1}]});
        let turn = take_back::alone(&e.state, "run_p1").await;

        // 1. `unrecorded_head = None` -> MUST refuse and leave candidate untouched at actual_sha.
        let err_none = resume(&e.state, &turn, &run, &preview, Some(Arc::clone(&integ)), None).await.unwrap_err();
        assert!(err_none.contains("又变过了"), "must refuse when unrecorded_head is None: {err_none}");
        assert_eq!(integ.source_ref().await, actual_sha, "candidate must not be rewound when unrecorded_head is None");
        assert_eq!(git(&integ.execution_path, &["rev-parse", "HEAD"]), actual_sha);

        // 2. `unrecorded_head` mismatched -> MUST refuse and leave candidate untouched at actual_sha.
        let wrong = "0000000000000000000000000000000000000000";
        let err_wrong = resume(&e.state, &turn, &run, &preview, Some(Arc::clone(&integ)), Some(wrong)).await.unwrap_err();
        assert!(err_wrong.contains("又变过了"), "must refuse when unrecorded_head mismatches: {err_wrong}");
        assert_eq!(integ.source_ref().await, actual_sha, "candidate must not be rewound when unrecorded_head mismatches");
        assert_eq!(git(&integ.execution_path, &["rev-parse", "HEAD"]), actual_sha);

        crate::worktree::Worktrees::new(&e.f.data_dir).cleanup(&child).await;
        integ.close(false).await.unwrap();
        e.f.shutdown_current().await;
    }
}
