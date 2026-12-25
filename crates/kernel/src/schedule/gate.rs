//! What a scheduled run must never do (design 3.3, G1–G6). A run only says a sentence for the
//! user; it may not approve a plan, name a member past planning, or speak in a session whose
//! plans go ahead without the user. Checked when a task is saved and again inside the
//! transaction that posts it.

use rusqlite::Connection;
use serde_json::Value;

use super::model::Reason;
use super::occurrence::MINUTE_MS;
use crate::error::ApiResult;
use crate::orchestrator::chat::is_compact_command;
use crate::orchestrator::{ACTIVE_THREAD_STATUSES, intent, skill_use, store as turns};
use crate::repo;
use crate::server::Shared;

/// A message nobody has answered yet keeps the session busy for this long: its planning may not
/// have written its status yet.
const UNANSWERED_MS: i64 = 5 * MINUTE_MS;
/// Added to the longest planning the settings allow before `PLANNING` counts as left behind by a
/// planner that failed or was cut off.
const PLANNING_MARGIN_MS: i64 = 5 * MINUTE_MS;

/// What the text checks need and a transaction cannot read: the members and the project's skills.
pub struct Facts {
    supervisor: String,
    workspace: String,
    agents: Vec<Value>,
    /// The sentence names no skill, or one that is granted and enabled.
    skill_ok: bool,
}

fn text(session: &Value, key: &str) -> String {
    session[key].as_str().unwrap_or_default().to_string()
}

impl Facts {
    pub async fn read(state: &Shared, session: &Value, content: &str) -> ApiResult<Facts> {
        let (supervisor, workspace) = (text(session, "supervisorAgentId"), text(session, "workspacePath"));
        let agents = state.agents(Some(supervisor.clone())).await?;
        let skill_ok = match skill_use::requested_name(None, content) {
            None => true,
            Some(name) => {
                let skills = skill_use::project_skills(state, &workspace).await;
                skill_use::match_skill(&skills, "", Some(&name)).is_some()
            }
        };
        Ok(Facts { supervisor, workspace, agents, skill_ok })
    }

    /// Whether the session is still the one the facts were read for.
    pub fn fit(&self, session: &Value) -> bool {
        self.supervisor == text(session, "supervisorAgentId") && self.workspace == text(session, "workspacePath")
    }

    /// The sentence as the orchestrator will read it.
    pub fn directive(&self, content: &str) -> intent::Directive {
        intent::parse(&intent::Request { content, ..Default::default() }, &self.agents)
    }
}

/// G1: only sessions whose plans wait for the user.
pub fn approval_off(session: &Value) -> Option<Reason> {
    (session["requirePlanApproval"] != true).then_some(Reason::ApprovalOff)
}

/// G2–G5: what the sentence itself may not be. The routes hand over the text as it is stored
/// (`words::plain`), and the loop reads that same text.
///
/// Of the three looks for an approval phrase the last, at the goal, finds everything the other two
/// do: an exact phrase holds no `/skill:`, no `@` and no `/plan`, so its goal is the phrase itself.
/// They stay so that a change of how goals are read cannot open this gate.
pub fn refused_text(content: &str, facts: &Facts) -> Option<Reason> {
    let directive = facts.directive(content);
    let goal = directive.clean_content.as_str();
    if directive.confirm_plan || intent::is_exact_plan_approval(content) || intent::is_exact_plan_approval(goal) {
        return Some(Reason::ApprovalPhrase);
    }
    // Also with the narrow colon, which is no note to anybody yet reads like one.
    let revises = |text: &str| intent::is_revision_note(text.trim_start()) || text.trim_start().starts_with("修改意见:");
    if revises(content) || revises(goal) {
        return Some(Reason::RevisionPrefix);
    }
    if directive.target_agent_id.is_some() {
        return Some(Reason::DirectMention);
    }
    if is_compact_command(goal) {
        return Some(Reason::Compact);
    }
    (!facts.skill_ok).then_some(Reason::SkillNotGranted)
}

/// G6: whether the session still has something under way at `wall` (the clock messages are
/// stamped with).
pub fn busy(conn: &Connection, session: &Value, wall: i64) -> ApiResult<Option<Reason>> {
    let id = text(session, "id");
    // Either way: a message of this very pass is stamped after `wall` was read.
    let away = |at: Option<i64>| (wall - at.unwrap_or(0)).abs();
    if session["planStatus"] == "PLANNING" {
        let longest = turns::read_policy(conn)?["planningTimeoutSeconds"]["total"].as_i64().unwrap_or(0) * 1000;
        if away(session["updatedAt"].as_i64()) <= longest + PLANNING_MARGIN_MS {
            return Ok(Some(Reason::BusyPlanning));
        }
    }
    if session["planStatus"] == "EXECUTING" {
        return Ok(Some(Reason::BusyExecuting));
    }
    let messages = repo::list_messages(conn, &id)?;
    if messages.iter().any(turns::is_pending_card) {
        return Ok(Some(Reason::BusyPendingPlan));
    }
    if repo::list_threads(conn, &id)?.iter().any(|t| ACTIVE_THREAD_STATUSES.contains(&t["status"].as_str().unwrap_or_default())) {
        return Ok(Some(Reason::BusyActiveThread));
    }
    let unanswered = messages.last().is_some_and(|m| m["type"] == "USER_TEXT" && away(m["timestamp"].as_i64()) < UNANSWERED_MS);
    Ok(unanswered.then_some(Reason::BusyPlanning))
}
