//! A turn that a scheduled task began, until the user in person says yes (block O4h). Nobody watches it, so the
//! kernel calls only what the kernel itself holds to reading: arguments the program enforces, never a request in the
//! prompt. A supervisor that cannot be held to reading is not called; the sentence waits on a card, and the user's
//! click starts it as if they had typed it then.
//!
//! What holds a program to reading is taken from its maker's documentation (docs/THREAT-MODEL.md), not tried out.

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use super::approve::Refusal;
use super::planner::find_agent;
use super::plans::{StepResult, UserRequest, agents_updated, emit, msg, new_plan_id, spawn_directive, str_of};
use super::scheduled_turn;
use super::store::{self, MessagePatch};
use crate::error::{ApiError, ApiResult};
use crate::server::Shared;
use crate::{logging, repo};

/// The CLIs `cli_args` knows arguments for. The same list is `SCHEDULE_READ_ONLY_CLIS` of packages/shared.
pub const READ_ONLY_CLIS: [&str; 1] = ["claude"];
/// What a planning that has no tools at all is denied on top: a server that is built into the CLI (claude-artifacts).
pub const NO_MCP: [&str; 2] = ["--disallowedTools", "mcp__*"];
/// `PlanPayload.heldTurn.reason`.
const NOT_READ_ONLY: &str = "supervisor_not_read_only";

/// The arguments for an answer nobody watches; `None` for a CLI that cannot be held to reading. Claude Code gets three
/// tools that only read, no MCP server and no tool of one, no hooks, no skills. Plan mode is on top of that: alone it
/// lets some commands run.
pub(super) fn cli_args(id: &str, prompt: &str) -> Option<Vec<String>> {
    if !READ_ONLY_CLIS.contains(&id) {
        return None;
    }
    let mut args = super::direct::cli_args(id, prompt, "", None)?;
    args.extend(
        [
            "--tools",
            "Read,Grep,Glob",
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
            NO_MCP[0],
            NO_MCP[1],
            "--permission-mode",
            "plan",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--setting-sources",
            "user",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]
        .map(String::from),
    );
    Some(args)
}

/// Whether `supervisor` would be called for an answer and cannot be held to reading. An API model is sent no tools, and
/// one that is not installed is not called at all.
pub(super) fn must_wait(agents: &[Value], supervisor: &str) -> bool {
    find_agent(agents, supervisor).is_some_and(|agent| {
        let id = agent["id"].as_str().unwrap_or_default();
        agent["kind"] == "cli"
            && agent["installed"] == true
            && agent["executablePath"].as_str().is_some_and(|p| !p.is_empty())
            && super::direct::cli_args(id, "", "", None).is_some()
            && cli_args(id, "").is_none()
    })
}

/// Leaves the card a due sentence waits on. It is no plan (`store::is_held_turn`); it keeps the
/// next due task away as one does.
pub(super) async fn hold(state: &Shared, session_id: &str, supervisor: (&str, &str), goal: &str, message_id: &str) -> StepResult<()> {
    let (id, name) = supervisor;
    let (st, sid, sup, sup_name) = (state.clone(), session_id.to_string(), id.to_string(), name.to_string());
    let (goal, origin) = (goal.to_string(), message_id.to_string());
    let (message, session) = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            // The user may have pressed 立即运行: then nothing fell due.
            let trigger = crate::schedule::store::trigger_of(&tx, &origin)?.unwrap_or_else(|| "scheduled".into());
            let why = if trigger == "manual" {
                "你点了“立即运行”，这句话还没有开始："
            } else {
                "到点了，这句话没有自动开始："
            };
            let quoted = goal.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
            let content = format!(
                "{why}\n\n{quoted}\n\n应用没法保证「{sup_name}」只读不改，所以在你点“现在开始”之前没有调用它，什么都没有做。\n\n\
                 要开始的话，点这张卡上的“现在开始”。这张卡没处理之前，这段对话后面到点的定时任务都会跳过。"
            );
            let plan = json!({
                "planId": new_plan_id(), "status": "PENDING", "originMessageId": origin, "originalGoal": goal, "attachmentIds": [],
                "planMarkdown": content, "proposedTasks": [], "revisionCount": 0, "feedbackHistory": [],
                "heldTurn": { "reason": NOT_READ_ONLY, "trigger": trigger, "supervisorId": sup, "supervisorName": sup_name },
            });
            let added = store::add_message(&tx, &sid, (&sup, &sup_name), "PLAN_APPROVAL_CARD", &content)?;
            let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
            let message = store::update_message(&tx, added["id"].as_str().unwrap_or_default(), patch)?
                .ok_or_else(|| ApiError::conflict("保存卡片失败", None))?;
            let session = match store::session_waits_for(&tx, &sid)? {
                Some(waits) => store::set_status(&tx, &sid, waits, None)?,
                None => None,
            };
            tx.commit()?;
            // With the card in one step: a conversation that is deleted now takes this along as well (`stand`).
            st.orchestrator.set_waits_to_start(&sup, true);
            Ok((message, session))
        })
        .await
        .map_err(msg)?;
    emit(state, "MESSAGE_ADDED", "message", message);
    if let Some(session) = session {
        emit(state, "SESSION_UPDATED", "session", session);
    }
    agents_updated(state, id).await;
    Ok(())
}

/// The supervisors named by the cards that wait to be started, of one session or of all. Whoever leads the session by
/// now may be another: the card keeps the one it waited for.
pub(crate) fn named(conn: &Connection, session: Option<&str>) -> rusqlite::Result<Vec<String>> {
    conn.prepare(
        "SELECT DISTINCT json_extract(plan_payload_json, '$.heldTurn.supervisorId') FROM messages
         WHERE type = 'PLAN_APPROVAL_CARD' AND (?1 IS NULL OR session_id = ?1)
           AND json_extract(plan_payload_json, '$.status') = 'PENDING'
           AND json_extract(plan_payload_json, '$.heldTurn.supervisorId') IS NOT NULL",
    )?
    .query_map([session], |r| r.get(0))?
    .collect()
}

/// How `agents` stand once such a card is started, put away or deleted with its conversation: one waits on as long as a
/// card names him, in whatever conversation. In the job that changed the cards, so that none comes in between, and after
/// its commit: it cannot fail, as what is stored by then has to go on. Where the cards cannot be read, nobody is said
/// to wait.
pub(crate) fn stand(state: &Shared, conn: &Connection, agents: &[String]) {
    let named = named(conn, None).unwrap_or_else(|error| {
        logging::warn("SCHEDULE", "没能核对还有谁在等你开始", json!({ "error": error.to_string() }));
        Vec::new()
    });
    for agent in agents {
        state.orchestrator.set_waits_to_start(agent, named.contains(agent));
    }
}

/// The user's click on that card (`plan/approve`): the sentence starts once, as if they had typed it now. A plan that
/// comes of it waits for them like any other. The click names the very card; a yes that does not is none.
pub(super) async fn start(state: &Shared, session_id: &str, card: &Value, req: &Value) -> Result<(), Refusal> {
    let plan = &card["planPayload"];
    if req["messageId"] != card["id"] || req["revisionCount"] != plan["revisionCount"] {
        return Err("请在那张卡片上点“现在开始”。".into());
    }
    crate::git_version::need(&state.data_dir).await?;
    let (st, sid, card_id) = (state.clone(), session_id.to_string(), str_of(card, "id"));
    let started = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let card = repo::get_message(&tx, &card_id)?.ok_or_else(|| ApiError::not_found("这张卡片已经不在了。", None))?;
            let mut plan = card["planPayload"].clone();
            if plan["status"] == "APPROVED" {
                return Ok(None);
            }
            if plan["status"] != "PENDING" {
                return Err(ApiError::conflict("这句话已经收起，不会开始。要做的话请重新发一次。", None));
            }
            let origin = plan["originMessageId"].as_str().unwrap_or_default().to_string();
            let said = repo::get_message(&tx, &origin)?.filter(|m| m["sessionId"] == sid.as_str() && m["type"] == "USER_TEXT");
            let said = said.ok_or_else(|| ApiError::conflict("那句话已经不在了，请重新发一次。", None))?;
            let supervisor = plan["heldTurn"]["supervisorId"].as_str().unwrap_or_default().to_string();
            plan["status"] = json!("APPROVED");
            let patch = MessagePatch { plan_payload: Some(plan), ..MessagePatch::default() };
            let message = store::update_message(&tx, &card_id, patch)?;
            scheduled_turn::open(&tx, &origin)?;
            let (status, progress) = super::planning::without_planning(&st, &tx, &sid)?;
            let session = store::set_status(&tx, &sid, status, progress)?;
            tx.commit()?;
            stand(&st, conn, std::slice::from_ref(&supervisor));
            Ok(Some((message, session, origin, str_of(&said, "content"), supervisor)))
        })
        .await?;
    // From here to `spawn_directive` nothing may fail or wait: the card says that the sentence has begun, and no other
    // click begins it. The route carries this to its end when the page goes away (`to_the_end`), and what the end of
    // the app cuts off is told by the next start (`tell_cut_off`).
    // `None`: another click was first.
    let Some((message, session, origin, content, supervisor)) = started else { return Ok(()) };
    for (kind, key, value) in [("MESSAGE_UPDATED", "message", message), ("SESSION_UPDATED", "session", session)] {
        if let Some(value) = value {
            emit(state, kind, key, value);
        }
    }
    let request = UserRequest { content, scheduled: true, started_by_user: true, ..UserRequest::default() };
    spawn_directive(state.clone(), session_id.to_string(), request, Vec::new(), origin);
    agents_updated(state, &supervisor).await;
    Ok(())
}

/// At start: the conversation is told when the sentence of `message_id`, begun by a click, was cut off by the end of the
/// app. Its card says 你点了开始 and does not begin it again; without this nothing would follow, and the run that says so
/// may be gone with its task. An answer that was stored to its end is one.
pub(super) fn tell_cut_off(conn: &Connection, message_id: &str) -> ApiResult<()> {
    let card: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT rowid, session_id, json_extract(plan_payload_json, '$.originalGoal') FROM messages
             WHERE session_id = (SELECT session_id FROM messages WHERE id = ?1) AND plan_payload_json IS NOT NULL
               AND json_extract(plan_payload_json, '$.originMessageId') = ?1
               AND json_extract(plan_payload_json, '$.heldTurn') IS NOT NULL
               AND json_extract(plan_payload_json, '$.status') = 'APPROVED'",
            [message_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((card, sid, goal)) = card else { return Ok(()) };
    let planning = repo::get_session(conn, &sid)?.is_some_and(|s| s["planStatus"] == "PLANNING");
    let answered: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE session_id = ? AND rowid > ? AND type = 'EXECUTION_FEEDBACK' AND content <> '')",
        rusqlite::params![sid, card],
        |r| r.get(0),
    )?;
    if answered && !planning {
        return Ok(());
    }
    let quoted = goal.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
    let content = format!(
        "你点了“现在开始”的这句话没有做完，应用中途退出了：\n\n{quoted}\n\n\
         它不会自己再开始。上面要是有写了一半的回答，不能算数。还要做的话，请把这句话重新发一次。"
    );
    store::add_message(conn, &sid, ("system", "系统"), "SYSTEM_EVENT", &content)?;
    if planning {
        store::set_status(conn, &sid, store::session_waits_for(conn, &sid)?.unwrap_or("IDLE"), Some(0.0))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "unattended_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "unattended_places_tests.rs"]
mod places_tests;
