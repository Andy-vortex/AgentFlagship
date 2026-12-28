//! Skills in planning and dispatch (`matchAndLoadSkill`, `listPrerequisiteSkills` and the prompt
//! sections of orchestration-support.ts): the project's skills with its grants laid over
//! `enabled`, the skill a message names or best matches, the prerequisite skills of a role, and
//! the blocks they add to the planning prompt and the worker's task.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::Connection;
use serde_json::json;

use super::text::{js_head, js_trim, re};
use crate::error::ApiResult;
use crate::logging;
use crate::org::effective::Applied;
use crate::org::supervise;
use crate::server::Shared;
use crate::skills::{Library, Skill};

/// `listSkills(workspace)` with the project's grants: an empty list without a workspace, as the
/// TypeScript kernel answers when project access is checked.
pub async fn project_skills(state: &Shared, workspace: &str) -> Vec<Skill> {
    if workspace.is_empty() {
        return Vec::new();
    }
    let worker = state.clone();
    let ws = workspace.to_string();
    let skills = tokio::task::spawn_blocking(move || worker.skills.list(Some(Path::new(&ws)))).await.unwrap_or_default();
    let ws = workspace.to_string();
    state.db.call(move |conn| super::plugins::granted_skills(conn, &ws, skills)).await.unwrap_or_default()
}

/// [`project_skills`], less what the position of `agent` does not allow (P14). The project's grant comes
/// first, so what the user took back stays away from everybody. `run`: held to the rules it began under as
/// well; one without a record is given no skill, nor is anybody while the organization cannot be read.
pub async fn member_skills(state: &Shared, workspace: &str, agent: &str, run: Option<String>) -> Vec<Skill> {
    let granted = project_skills(state, workspace).await;
    let (worker, agent) = (state.clone(), agent.to_string());
    let narrowed = state.db.call(move |conn| within_position(&worker, conn, granted, &agent, run.as_deref())).await;
    narrowed.unwrap_or_else(|error| {
        logging::error("ORG", "核对不了职位能用哪些技能，这次一个都没给", json!({"error": error.message}));
        Vec::new()
    })
}

fn within_position(state: &Shared, conn: &Connection, mut granted: Vec<Skill>, agent: &str, run: Option<&str>) -> ApiResult<Vec<Skill>> {
    let mut org = Applied::now(conn)?;
    if !org.in_force() {
        return Ok(granted);
    }
    if let Some(run) = run {
        org = Applied::for_run(conn, &super::runs::get_run(conn, run)?.unwrap_or_default())?;
    }
    let allowed = org.effective(supervise::member(&state.agents_in(conn, None)?, agent));
    for skill in &mut granted {
        skill.enabled &= allowed.allows_skill(&super::plugins::skill_key(skill));
    }
    Ok(granted)
}

/// Why the skill the user named cannot be used by `agent`: its position, an organization nobody can read, or
/// else the project.
pub async fn why_not(state: &Shared, workspace: &str, agent: &str, name: &str) -> String {
    const PLAIN: &str = "技能不可用，已停止本次点名。";
    let Some(skill) = match_skill(&project_skills(state, workspace).await, "", Some(name)) else { return PLAIN.into() };
    let (worker, agent) = (state.clone(), agent.to_string());
    let refusal = state.db.call(move |conn| {
        let agents = worker.agents_in(conn, None)?;
        let id = supervise::member(&agents, &agent);
        let called = super::plans::display_name(&agents, id);
        Ok(Applied::now(conn)?.skill_refusal(id, &called, (&super::plugins::skill_key(&skill), &skill.name)))
    });
    match refusal.await {
        Ok(refusal) => refusal.unwrap_or_else(|| PLAIN.into()),
        Err(error) if supervise::is_refusal(&error) => format!("没有用技能“{name}”，这次点名没有开始。{}", error.message),
        Err(_) => PLAIN.into(),
    }
}

/// The skill a revised card names. Under positions only one that was read for it: the name on the old card
/// may be of a skill the member may not use any more.
pub async fn named_again(state: &Shared, read: Option<&Skill>, before: Option<&str>) -> Option<String> {
    if let Some(skill) = read {
        return Some(skill.name.clone());
    }
    let free = state.db.call(|conn| Ok(!Applied::now(conn)?.in_force())).await.unwrap_or(false);
    before.filter(|_| free).map(str::to_string)
}

/// The keys of the skills a plan is made with.
pub fn keys<'a>(skills: impl IntoIterator<Item = &'a Skill>) -> Vec<String> {
    skills.into_iter().map(super::plugins::skill_key).collect()
}

/// `recordSkill`: counts the use of skills a session loaded into a prompt.
pub async fn record_use(state: &Shared, session_id: &str, workspace: &str, skills: &[Skill]) {
    if skills.is_empty() {
        return;
    }
    let rows: Vec<(String, usize)> = skills.iter().map(|s| (super::plugins::skill_key(s), s.content.len())).collect();
    let (sid, ws) = (session_id.to_string(), workspace.to_string());
    let _ = state
        .db
        .call(move |conn| {
            for (key, bytes) in &rows {
                super::plugins::record(conn, &ws, &sid, key, "ok", 0.0, *bytes)?;
            }
            Ok(())
        })
        .await;
}

/// `matchAndLoadSkill`: the enabled skill named explicitly (by name, file name with or without
/// `.md`, or id), or else the best matching enabled domain skill.
pub fn match_skill(skills: &[Skill], task: &str, explicit: Option<&str>) -> Option<Skill> {
    if skills.is_empty() {
        return None;
    }
    if let Some(name) = explicit {
        let target = js_trim(name).to_lowercase();
        let found = skills.iter().find(|s| {
            let file = s.filename.to_lowercase();
            s.name.to_lowercase() == target || file == target || MD_SUFFIX.replace(&file, "") == target || s.id.to_lowercase() == target
        });
        return found.filter(|s| s.enabled).cloned();
    }
    Library::best_match(skills, task)
}

static MD_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.md$"));
static EXPLICIT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/skill:([^\s]+)"));
static FRONTMATTER: LazyLock<Regex> = LazyLock::new(|| re(r"^---\r?\n[\s\S]*?\r?\n---\r?\n?"));

/// The skill a send-message request names, as the route checks it: `skillName`, or the first
/// `/skill:` word of the content.
pub fn requested_name(skill_name: Option<&str>, content: &str) -> Option<String> {
    let named = skill_name.map(js_trim).filter(|n| !n.is_empty());
    named.map(str::to_string).or_else(|| EXPLICIT.captures(content).map(|c| c[1].to_string()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Supervisor,
    Worker,
}

/// `listPrerequisiteSkills(role, workspace)` over the project's skills.
pub fn prerequisites(skills: &[Skill], role: Role) -> Vec<Skill> {
    skills
        .iter()
        .filter(|s| s.enabled && s.is_prerequisite)
        .filter(|s| {
            let scope = s.scope.as_deref().unwrap_or("both");
            match role {
                Role::Supervisor => scope != "worker",
                Role::Worker => scope != "supervisor",
            }
        })
        .cloned()
        .collect()
}

/// `prerequisiteSkillsSection`.
pub fn prerequisite_section(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let blocks: Vec<String> = skills.iter().map(|s| format!("### {}\n{}", s.name, js_head(&s.content, 2200))).collect();
    format!("[前置技能规范（高优先级，先于具体领域规范执行）]\n{}", blocks.join("\n\n"))
}

/// `buildWorkerPrerequisiteHint`.
pub fn worker_prerequisite_hint(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    let bodies: Vec<String> = skills
        .iter()
        .map(|s| {
            let body = FRONTMATTER.replace(&s.content, "");
            format!("### {}\n{}", s.name, js_head(js_trim(&body), 1800))
        })
        .collect();
    format!("[前置工程纪律: {}]\n{}", names.join("、"), bodies.join("\n\n"))
}

/// `matchedSkillSection`.
pub fn matched_section(skill: Option<&Skill>) -> String {
    skill.map(|s| format!("[挂载 Skill: {}]\n{}", s.name, js_head(&s.content, 2500))).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, enabled: bool, pre: bool, scope: Option<&str>) -> Skill {
        Skill {
            id: format!("skill_{name}"),
            filename: format!("{name}.md"),
            name: name.into(),
            description: String::new(),
            triggers: Vec::new(),
            content: format!("---\nname: {name}\n---\n正文 {name}"),
            enabled,
            is_prerequisite: pre,
            scope: scope.map(str::to_string),
            source: "global",
            updated_at: 0.0,
        }
    }

    #[test]
    fn explicit_names_need_an_enabled_skill() {
        let skills = vec![skill("Review", true, false, None), skill("off", false, false, None)];
        assert_eq!(match_skill(&skills, "", Some(" review ")).map(|s| s.name), Some("Review".into()));
        assert_eq!(match_skill(&skills, "", Some("REVIEW.MD")).map(|s| s.name), Some("Review".into()));
        assert_eq!(match_skill(&skills, "", Some("skill_Review")).map(|s| s.name), Some("Review".into()));
        assert!(match_skill(&skills, "", Some("off")).is_none());
        assert!(match_skill(&skills, "", Some("missing")).is_none());
    }

    #[test]
    fn requested_names_and_sections() {
        assert_eq!(requested_name(Some("  "), "做 /SKILL:审查 一下"), Some("审查".into()));
        assert_eq!(requested_name(Some(" a "), "/skill:b"), Some("a".into()));
        assert_eq!(requested_name(None, "plain"), None);
        let pre = vec![skill("a", true, true, None), skill("b", true, true, Some("worker")), skill("c", false, true, None)];
        assert_eq!(prerequisites(&pre, Role::Supervisor).len(), 1);
        assert_eq!(prerequisites(&pre, Role::Worker).len(), 2);
        assert_eq!(worker_prerequisite_hint(&pre[..1]), "[前置工程纪律: a]\n### a\n正文 a");
        assert!(prerequisite_section(&pre[..1]).starts_with("[前置技能规范（高优先级，先于具体领域规范执行）]\n### a\n---\nname: a"));
        assert_eq!(matched_section(None), "");
    }
}
