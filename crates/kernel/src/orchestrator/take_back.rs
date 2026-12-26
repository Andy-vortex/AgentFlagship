//! An approval is used up only by a run that has begun. When nothing could be begun, whatever the reason, the
//! card goes back to waiting for the user's yes, with what the project is now; the run's record says that it
//! never began, and makes room for the next approval of the same card.
//!
//! "Begun" is one fact: a member of the run was started ([`launched`]). It is stored before the member is, so what
//! costs money is never taken for nothing. Until then the record keeps the card as it was before the click
//! (`cardBefore`). Every way a run can end without that leads here: nothing asks which step it was that failed.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

use super::managed::{approval_workspace, emit};
use super::plans::{agents_updated, has_active_threads};
use super::stopping::has_ended_task;
use super::store::{self, MessagePatch};
use super::{Overlay, runs};
use crate::error::ApiResult;
use crate::local::work;
use crate::server::Shared;
use crate::{logging, repo};

/// The record keeps the card as it was: an approval that has not been used up yet.
pub const CARD_BEFORE: &str = "cardBefore";
/// On the record: this run never began. On the card: why its last approval came to nothing.
pub const NOT_BEGUN: &str = "notBegun";
/// Told to a click that is not answered yet when the kernel is closed.
pub const CLOSING: &str = "程序正在退出，这一轮还没有开始。重新打开程序后，没有开始的方案会回到待批准。";

static CLICKS: LazyLock<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

/// One approval of a card at a time: whoever comes second is told what became of the first, not that all is well
/// while nobody knows yet.
pub async fn alone(state: &Shared, session_id: &str, plan_id: &str) -> OwnedMutexGuard<()> {
    let key = json!([state.data_dir.to_string_lossy(), session_id, plan_id]).to_string();
    let turn = {
        let mut clicks = CLICKS.lock().unwrap_or_else(PoisonError::into_inner);
        clicks.retain(|_, turn| turn.strong_count() > 0);
        let turn = clicks.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        clicks.insert(key, Arc::downgrade(&turn));
        turn
    };
    turn.lock_owned().await
}

/// What an approval that was stored came to: `Ok` when a member of its run was started, or the run waits for one that
/// is busy; otherwise why not, with the card back. As long as neither is known, this waits.
pub async fn came_to(state: &Shared, session_id: &str, plan_id: &str) -> Result<(), String> {
    let run_id = format!("run_{plan_id}");
    if let Some((_, ctl)) = state.orchestrator.registry().run(&run_id) {
        if state.orchestrator.shutting_down() {
            ctl.answer(Err(CLOSING.into()));
        }
        return ctl.answered().await;
    }
    // It is over already, or a kernel that was closed, or an earlier version, left it.
    let (sid, pid) = (session_id.to_string(), plan_id.to_string());
    let (card, run, session) = state
        .db
        .call(move |conn| Ok((store::plan_card(conn, &sid, &pid, None)?, runs::get_run(conn, &run_id)?, repo::get_session(conn, &sid)?)))
        .await
        .map_err(|e| e.message)?;
    if card["planPayload"]["status"] != "APPROVED" {
        return if card["planPayload"][NOT_BEGUN].is_object() { Err(words(&card)) } else { Ok(()) };
    }
    match run.filter(never_began) {
        None => Ok(()),
        Some(run) => {
            let workspace = session.map(|s| text(&s, "workspacePath").to_string()).unwrap_or_default();
            Err(take_back(state, text(&run, "runId"), &workspace, "上次批准之后没能开始").await)
        }
    }
}

/// What is told of a card that waits again: what it says itself.
fn words(card: &Value) -> String {
    let now = &card["planPayload"][NOT_BEGUN];
    let place = match (now["branch"].as_str(), now["commit"].as_str()) {
        (Some(branch), Some(commit)) => format!("项目现在在分支 {branch}（提交 {}）。", commit.get(..7).unwrap_or(commit)),
        _ => String::new(),
    };
    let why = text(now, "why");
    format!("{why}这一轮没有开始，这次批准没有用掉，方案回到了待批准。{place}请看过之后在方案卡片上重新批准。")
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// Whether a member was started, as far as these attempts of a run tell. One that is only noted counts: whether its
/// executor came up is noted when that has ended (`launched: false`), and a kernel closed in between does not know.
pub fn launched(attempts: &Value) -> bool {
    attempts.as_array().into_iter().flatten().any(|a| a["launched"] != false)
}

/// Whether `run` ended, or was cut off, before any member was started. One of an earlier version that its user has ended
/// stays ended.
pub fn never_began(run: &Value) -> bool {
    !launched(&run["attempts"])
        && !has_ended_task(run) // the user's own decision
        && (run[CARD_BEFORE].is_object() || run["cancelled"] != true)
        && ["PREPARING", "RUNNING", "REVIEWING", "INTERRUPTED", "BLOCKED"].contains(&text(run, "phase"))
}

/// Puts the approved card of `run_id` back to `PENDING`, and has the record say that the run never began. `None`,
/// and nothing changed, when it did begin or no card was approved for it. The caller's transaction.
pub fn put_back(conn: &Connection, run_id: &str, why: &str) -> ApiResult<Option<Value>> {
    let Some(mut run) = runs::get_run(conn, run_id)?.filter(never_began) else { return Ok(None) };
    let session_id = text(&run, "sessionId").to_string();
    let card = repo::list_messages(conn, &session_id)?.into_iter().find(|m| {
        let plan = &m["planPayload"];
        m["type"] == "PLAN_APPROVAL_CARD" && plan["status"] == "APPROVED" && plan["runId"] == run_id && plan["planId"] == run["planId"]
    });
    let Some(card) = card else { return Ok(None) };
    // Recorded by an earlier version, a run does not have the card: its tasks stay as they were approved.
    let mut plan = if run[CARD_BEFORE].is_object() { run[CARD_BEFORE].clone() } else { card["planPayload"].clone() };
    if let Some(plan) = plan.as_object_mut() {
        plan.remove("runId");
    }
    plan["status"] = json!("PENDING");
    plan[NOT_BEGUN] = json!({"why": why});
    let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
    let message = store::update_message(conn, text(&card, "id"), patch)?;
    for id in run["threadIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if runs::get_thread(conn, id)?.is_some_and(|t| t["sessionId"] == session_id.as_str() && t["status"] != "FAILED") {
            runs::update_thread(conn, id, &json!({"status": "FAILED", "latestLine": "没有开始，方案回到了待批准"}))?;
        }
    }
    run["phase"] = json!("INTERRUPTED");
    run["interruptedPhase"] = json!("PREPARING");
    run["creatingCandidate"] = json!(false);
    run["settled"] = json!(true);
    run["summary"] = json!(why);
    run[NOT_BEGUN] = json!(true);
    run[CARD_BEFORE] = Value::Null;
    runs::save_run(conn, run_id, &run)?;
    let status = if has_active_threads(conn, &session_id)? { "EXECUTING" } else { "AWAITING_PLAN_APPROVAL" };
    store::set_status(conn, &session_id, status, None)?;
    Ok(message)
}

/// Frees the id of a run that never began for the next approval of its card. Only the count of its revisions goes on.
pub fn make_room(conn: &Connection, run_id: &str, never: &Value) -> ApiResult<()> {
    let left = json!({"runId": run_id, "sessionId": never["sessionId"], "schemaVersion": 1, "revision": never["revision"]});
    repo::write_setting(conn, &runs::run_key(run_id), &left)?;
    Ok(())
}

/// [`put_back`] for the approval that has just come to nothing, told to everybody; what to tell the user of it.
pub async fn take_back(state: &Shared, run_id: &str, workspace: &str, why: &str) -> String {
    let why = why.trim_end_matches('。');
    let (rid, reason) = (run_id.to_string(), format!("{why}。"));
    let put = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let card = put_back(&tx, &rid, &reason)?;
            let session = card.as_ref().map(|c| repo::get_session(&tx, text(c, "sessionId"))).transpose()?.flatten();
            tx.commit()?;
            let mut threads = Vec::new();
            if let Some(run) = runs::get_run(conn, &rid)?.filter(|_| card.is_some()) {
                for id in run["threadIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    threads.extend(runs::get_thread(conn, id)?);
                }
            }
            Ok(card.zip(session).map(|(card, session)| (card, session, threads)))
        })
        .await;
    let (card, session, threads) = match put {
        Ok(Some(put)) => put,
        Ok(None) => return format!("{why}。这一轮没有开始。"),
        Err(e) => {
            logging::error("RUN", "没有开始的方案未能放回待批准", json!({"runId": run_id, "error": e.message}));
            return format!("{why}。这一轮没有开始，但没能把方案放回待批准，重新打开程序后会放回。");
        }
    };
    let card = with_place(state, &card, workspace).await.unwrap_or(card);
    let told = words(&card);
    let supervisor = text(&card, "senderId").to_string();
    for thread in threads {
        emit(state, "THREAD_UPDATED", "thread", thread);
    }
    emit(state, "MESSAGE_UPDATED", "message", card);
    emit(state, "SESSION_UPDATED", "session", session);
    let waiting = Overlay { status: "AWAITING_PLAN_APPROVAL", progress: 25, title: Some("等待方案确认".into()) };
    state.orchestrator.set_overlay(&supervisor, Some(waiting));
    agents_updated(state, &supervisor).await;
    told
}

/// Writes on a card that was put back where the project is now. `None` when it is not known, or not the user's to
/// know (the program's own copy of a local folder), or the card was dealt with meanwhile.
async fn with_place(state: &Shared, card: &Value, workspace: &str) -> Option<Value> {
    if work::needs_card(state, workspace).await {
        return None;
    }
    let facts = approval_workspace(workspace).await.ok()?;
    let branch = facts.get("originalBranch")?.as_str()?;
    let (branch, commit) = (json!(branch.strip_prefix("refs/heads/").unwrap_or(branch)), facts.get("originalSha")?.clone());
    let (id, shown) = (text(card, "id").to_string(), card["planPayload"].clone());
    let written = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let Some(mut plan) = repo::get_message(&tx, &id)?.map(|m| m["planPayload"].clone()).filter(|now| *now == shown) else {
                return Ok(None);
            };
            plan[NOT_BEGUN]["branch"] = branch;
            plan[NOT_BEGUN]["commit"] = commit;
            let card = store::update_message(&tx, &id, MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() })?;
            tx.commit()?;
            Ok(card)
        })
        .await;
    written.ok().flatten()
}

/// The cards `runs::recover` put back at the start get where their project is now. Asks Git, so nobody waits for it.
pub async fn note_places(state: Shared) {
    let cards = state.db.call(|conn| {
        let mut cards = Vec::new();
        for run in repo::list_managed_runs(conn, None)?.iter().filter(|run| run[NOT_BEGUN] == true) {
            let of_run = |m: &Value| store::is_pending_card(m) && m["planPayload"]["planId"] == run["planId"];
            for card in repo::list_messages(conn, text(run, "sessionId"))?.into_iter().filter(of_run) {
                let told = &card["planPayload"][NOT_BEGUN];
                if told.is_object() && told["commit"].is_null() {
                    cards.push((card, text(run, "workspaceKey").to_string()));
                }
            }
        }
        Ok(cards)
    });
    for (card, workspace) in cards.await.unwrap_or_default() {
        if let Some(card) = with_place(&state, &card, &workspace).await {
            emit(&state, "MESSAGE_UPDATED", "message", card);
        }
    }
}
