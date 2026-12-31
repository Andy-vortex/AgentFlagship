//! Whether a planning may begin and go on under the organization in force: the supervisor may lead
//! (P1), and somebody is left to plan for (P4, P5, G1). A refusal is a message in the session and, as
//! every failed directive, the `ERROR` event; the session then stands as if nothing had been planned.
//! While nothing is enforced nothing is refused, sent or stored here.

use std::collections::HashSet;

use serde_json::Value;

use super::plans::{StepResult, agents_updated, emit, has_active_threads, msg, streaming};
use super::store::{self, MessagePatch};
use super::{planner, routing};
use crate::error::ApiResult;
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::server::Shared;
use crate::{logging, repo};

/// Before the supervisor answers or plans anything.
pub(super) async fn may_begin(state: &Shared, session_id: &str, supervisor: &str, agents: &[Value]) -> StepResult<()> {
    let org = state.db.call(|conn| Applied::now(conn)).await.map_err(msg)?;
    let Err(refused) = supervise::permitted(&org, agents, supervisor) else { return Ok(()) };
    Err(tell(state, session_id, None, None, true, refused.message).await)
}

/// Once the session is being planned, as positions may have changed since it began: `planners` are the
/// supervisor, then the member routed to in his place if there is one.
pub(super) async fn may_go_on(
    state: &Shared,
    session_id: &str,
    planners: &[&str],
    agents: &[Value],
    placeholder: Option<&str>,
) -> StepResult<Applied> {
    let org = match state.db.call(|conn| Applied::now(conn)).await {
        Ok(org) => org,
        Err(error) => return Err(stop(state, session_id, planners[0], placeholder, error.message).await),
    };
    for id in planners {
        if let Err(refused) = supervise::permitted(&org, agents, id) {
            return Err(stop(state, session_id, planners[0], placeholder, refused.message).await);
        }
    }
    Ok(org)
}

/// Before a card is replaced by a revised plan; the card stays as it is when this refuses.
pub(super) async fn may_revise(state: &Shared, session_id: &str) -> ApiResult<()> {
    let sid = session_id.to_string();
    let (org, session) = state.db.call(move |conn| Ok((Applied::now(conn)?, repo::get_session(conn, &sid)?))).await?;
    let Some(session) = session.filter(|_| org.in_force()) else { return Ok(()) };
    let supervisor = session["supervisorAgentId"].as_str().unwrap_or_default();
    let agents = state.agents(Some(supervisor.to_string())).await?;
    supervise::permitted(&org, &agents, supervisor)?;
    supervise::roster(&org, &agents, supervisor, planner::candidate_workers(&agents, supervisor)).map(drop)
}

/// Ends a planning that was refused on its way: the reason takes the place of the placeholder, and the
/// session no longer says it is planning. Gives the reason back for the `ERROR` event.
pub(super) async fn stop(state: &Shared, session_id: &str, supervisor: &str, placeholder: Option<&str>, reason: String) -> String {
    tell(state, session_id, Some(supervisor), placeholder, true, reason).await
}

/// Ends a planning that failed before reaching a model when a placeholder already exists: replaces the
/// placeholder with `reason`, puts the session back if still `PLANNING`, and clears the overlay. Never
/// inserts a synthetic organization event when there is no placeholder.
pub(super) async fn close_placeholder(
    state: &Shared,
    session_id: &str,
    supervisor: &str,
    placeholder: Option<&str>,
    reason: String,
) -> String {
    let Some(id) = placeholder else { return reason };
    tell(state, session_id, Some(supervisor), Some(id), false, reason).await
}

/// `planning`: the supervisor of a planning that has begun and ends here.
async fn tell(
    state: &Shared,
    session_id: &str,
    planning: Option<&str>,
    placeholder: Option<&str>,
    add_if_missing: bool,
    reason: String,
) -> String {
    let (sid, text, placeholder_id, ends) = (session_id.to_string(), reason.clone(), placeholder.map(str::to_string), planning.is_some());
    let told = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let patch = MessagePatch { content: Some(text.clone()), ..MessagePatch::default() };
            let replaced = placeholder_id.map(|id| store::update_message(&tx, &id, patch)).transpose()?.flatten();
            let message = match replaced {
                Some(message) => Some(("MESSAGE_UPDATED", message)),
                None if add_if_missing => {
                    Some(("MESSAGE_ADDED", store::add_message(&tx, &sid, ("system", "组织架构"), "SYSTEM_EVENT", &text)?))
                }
                None => None,
            };
            let planned = ends && repo::get_session(&tx, &sid)?.is_some_and(|s| s["planStatus"] == "PLANNING");
            let session = if !planned {
                None
            } else if has_active_threads(&tx, &sid)? {
                store::set_status(&tx, &sid, "EXECUTING", None)?
            } else if let Some(waits) = store::session_waits_for(&tx, &sid)? {
                store::set_status(&tx, &sid, waits, None)?
            } else {
                store::set_status(&tx, &sid, "IDLE", Some(0.0))?
            };
            tx.commit()?;
            Ok((message, session))
        })
        .await;
    match told {
        Ok((message, session)) => {
            if let Some((kind, message)) = message {
                emit(state, kind, "message", streaming(&message, false));
            }
            if let Some(session) = session {
                emit(state, "SESSION_UPDATED", "session", session);
            }
        }
        Err(e) => {
            logging::warn("PLAN", "规划被拒的说明没有写入会话", serde_json::json!({"sessionId": session_id, "error": e.message}));
            if let Some(id) = placeholder
                && !state.orchestrator.shutting_down()
                && let Ok(Some(message)) = super::late::closed(state, id.to_string(), &reason).await
            {
                emit(state, "MESSAGE_UPDATED", "message", streaming(&message, false));
            }
        }
    }
    if let Some(supervisor) = planning {
        state.orchestrator.set_overlay(supervisor, None);
        agents_updated(state, supervisor).await;
    }
    reason
}

/// The member a plan's tasks would go to first, from the same list the planner is told of; `None` when
/// nobody is left on it.
pub(super) fn worker_preview(org: &Applied, supervisor: &str, agents: &[Value], providers: &[Value], policy: &Value) -> Option<Value> {
    let none = HashSet::new();
    if !org.in_force() {
        return Some(routing::worker_route(supervisor, agents, providers, policy, None, &none));
    }
    let roster = supervise::roster(org, agents, supervisor, planner::candidate_workers(agents, supervisor)).ok()?;
    // A provider can be routed to without its member.
    let providers: Vec<Value> = providers.iter().filter(|p| roster.iter().any(|a| a["providerId"] == p["id"])).cloned().collect();
    Some(routing::worker_route(supervisor, &roster, &providers, policy, None, &none))
}
