//! What would go wrong if the positions were enforced (`OrgDiagnostic`, ext-roles.md 5.4), worked
//! out when the organization is read: it also depends on the members there are, on the sessions'
//! supervisors and on who can review. A member without a position is not restricted.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::orchestrator::plugins::is_tool;
use crate::util;

use super::known;
use super::model::{Draft, Grants, Member, Position, TaskRole, USER_NODE};

/// `ORG_DIAGNOSTIC_SEVERITY`, in the order the findings are listed. `REPORTS_CYCLE` is never found
/// in a stored organization: a write with a circle is refused.
pub const SEVERITY: [(&str, &str); 12] = [
    ("NO_SUPERVISOR_ELIGIBLE", "error"),
    ("CURRENT_SUPERVISOR_NOT_ELIGIBLE", "error"),
    ("NO_REVIEWER_PATH", "error"),
    ("NO_EXECUTOR_FOR_ROLE", "warn"),
    ("REVIEWER_RANK_UNSATISFIABLE", "error"),
    ("SUBTREE_EMPTY", "warn"),
    ("REPORTS_CYCLE", "error"),
    ("UNKNOWN_MEMBER", "warn"),
    ("UNKNOWN_MCP_TOOL", "warn"),
    ("POSITION_LOST", "error"),
    ("MEMBER_ID_CLASH", "error"),
    ("MEMBER_OLD_ROWS", "warn"),
];

/// A member of the current list, as far as the findings need it.
#[derive(Clone)]
pub struct Agent {
    pub id: String,
    pub installed: bool,
    /// Works in the project's files (a CLI); an API member does not.
    pub workspace: bool,
    /// A review by it could run today (`batch_review::pick_reviewer`).
    pub can_run_review: bool,
}

/// A session and its supervisor.
pub struct Supervised {
    pub session_id: String,
    pub agent_id: String,
}

pub(super) fn finding(code: &str, message: String) -> Value {
    let severity = SEVERITY.iter().find(|(known, _)| *known == code).expect("listed").1;
    json!({ "code": code, "severity": severity, "message": message })
}

/// Stable digest of an error-level finding: its code and the sorted, deduplicated ids of the
/// objects it involves (members, positions, sessions). No timestamps and no display text.
pub(super) fn digest(code: &str, agents: &[&str], positions: &[&str], sessions: &[&str]) -> String {
    fn canon<'a>(items: &[&'a str]) -> Vec<&'a str> {
        let mut list: Vec<&'a str> = items.to_vec();
        list.sort_unstable();
        list.dedup();
        list
    }
    let payload = json!([code, canon(agents), canon(positions), canon(sessions)]);
    util::hex(&Sha256::digest(payload.to_string().as_bytes()))[..32].to_string()
}

fn error_finding(code: &str, message: String, agents: &[&str], positions: &[&str], sessions: &[&str]) -> Value {
    let mut one = finding(code, message);
    one["digest"] = json!(digest(code, agents, positions, sessions));
    one
}

/// The codes of the error-level findings, each once.
#[cfg(test)]
pub fn error_codes(diagnostics: &[Value]) -> Vec<&str> {
    let mut codes: Vec<&str> = diagnostics.iter().filter(|d| d["severity"] == "error").filter_map(|d| d["code"].as_str()).collect();
    codes.dedup();
    codes
}

pub fn diagnose(org: &Draft, agents: &[Agent], sessions: &[Supervised]) -> Vec<Value> {
    let ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
    let twins = known::twins_among(&ids);
    let row = |id: &str| -> Option<&Member> { known::row(&org.members, id, &twins) };
    let position_id = |id: &str| -> Option<&str> { row(id)?.position_id.as_deref() };
    let position = |id: &str| -> Option<&Position> {
        let held = position_id(id)?;
        org.positions.iter().find(|p| p.id == held)
    };
    // A position that is not there (only after an edit by hand) allows nothing, as in `effective`.
    let is_lost = |id: &str| row(id).is_some_and(|m| m.position_id.is_some()) && position(id).is_none();
    // Neither may a member who could be another one.
    let is_out = |id: &str| known::is_twin(&twins, id) || is_lost(id);
    // No position, no restriction.
    let allows = |id: &str, permission: fn(&Grants) -> bool| !is_out(id) && position(id).is_none_or(|p| permission(&p.grants));
    let mut found = Vec::new();

    let present: Vec<&Agent> = agents.iter().filter(|a| a.installed).collect();
    let present_ids: Vec<&str> = present.iter().map(|a| a.id.as_str()).collect();
    let present_positions: Vec<&str> = present_ids.iter().filter_map(|id| position_id(id)).collect();
    let leaders: Vec<&Agent> = present.iter().filter(|a| allows(&a.id, |g| g.can_supervise)).copied().collect();
    if leaders.is_empty() {
        found.push(error_finding(
            "NO_SUPERVISOR_ELIGIBLE",
            "没有任何成员可以当主控，新需求会没人出方案。".into(),
            &present_ids,
            &present_positions,
            &[],
        ));
    }

    let barred: Vec<&Supervised> = sessions.iter().filter(|s| !allows(&s.agent_id, |g| g.can_supervise)).collect();
    if !barred.is_empty() {
        let mut ids: Vec<&str> = barred.iter().map(|s| s.agent_id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        let session_ids: Vec<&str> = barred.iter().map(|s| s.session_id.as_str()).collect();
        let barred_positions: Vec<&str> = ids.iter().filter_map(|id| position_id(id)).collect();
        let mut one = error_finding(
            "CURRENT_SUPERVISOR_NOT_ELIGIBLE",
            format!("有 {} 个对话的主控，职位不允许当主控。", barred.len()),
            &ids,
            &barred_positions,
            &session_ids,
        );
        one["agentIds"] = json!(ids);
        one["sessionIds"] = json!(session_ids);
        found.push(one);
    }

    let reviewers: Vec<&Agent> = leaders.iter().filter(|a| allows(&a.id, |g| g.can_review)).copied().collect();
    if !reviewers.iter().any(|a| a.can_run_review) {
        let message = if reviewers.is_empty() {
            "没有成员能复核：所有任务都会停在“受阻，未合入”。"
        } else {
            "职位允许复核的成员，现在都没法复核：需要一位能用的 API 成员，或允许 Claude 在项目里复核。否则所有任务都会停在“受阻，未合入”。"
        };
        found.push(error_finding("NO_REVIEWER_PATH", message.into(), &present_ids, &present_positions, &[]));
    }

    for (role, key, name) in [
        (TaskRole::Design, "design", "设计"),
        (TaskRole::Implement, "implement", "实现"),
        (TaskRole::Verify, "verify", "验证"),
        (TaskRole::Docs, "docs", "文档"),
    ] {
        let writes = matches!(role, TaskRole::Implement | TaskRole::Docs);
        let takes = |a: &&&Agent| {
            a.workspace
                && !is_out(&a.id)
                && position(&a.id).is_none_or(|p| p.grants.roles.contains(&role) && (p.grants.can_write || !writes))
        };
        if present.iter().find(takes).is_none() {
            let mut one = finding("NO_EXECUTOR_FOR_ROLE", format!("没有成员能接“{name}”任务。"));
            one["role"] = json!(key);
            found.push(one);
        }
    }

    if org.rules.reviewer_outranks && !reviewers.is_empty() {
        // Without a position: the lowest rank.
        let rank = |a: &Agent| position(&a.id).map_or(9, |p| p.rank);
        let highest = reviewers.iter().map(|a| rank(a)).min().unwrap_or(9);
        let is_reviewer = |a: &Agent| reviewers.iter().any(|r| r.id == a.id);
        let blocked: Vec<&str> = present
            .iter()
            .filter(|a| a.workspace && !is_reviewer(a) && !is_out(&a.id) && position(&a.id).is_none_or(|p| !p.grants.roles.is_empty()))
            .filter(|a| rank(a) <= highest)
            .map(|a| a.id.as_str())
            .collect();
        if !blocked.is_empty() {
            let involved: Vec<&str> = reviewers.iter().map(|a| a.id.as_str()).chain(blocked).collect();
            let involved_positions: Vec<&str> = involved.iter().filter_map(|id| position_id(id)).collect();
            found.push(error_finding(
                "REVIEWER_RANK_UNSATISFIABLE",
                "没有一位能复核的成员职级高过所有干活的人，复核会一直受阻。".into(),
                &involved,
                &involved_positions,
                &[],
            ));
        }
    }

    if org.rules.subtree_dispatch {
        let alone: Vec<&str> =
            leaders.iter().map(|a| a.id.as_str()).filter(|id| !org.members.iter().any(|m| m.reports_to.as_deref() == Some(*id))).collect();
        if !alone.is_empty() {
            let mut one = finding("SUBTREE_EMPTY", "有成员可以当主控，但没有下属：由他当主控时，任务派不出去。".into());
            one["agentIds"] = json!(alone);
            found.push(one);
        }
    }

    let known = |id: &str| agents.iter().any(|a| a.id == id);
    let mut gone: Vec<&str> = org
        .members
        .iter()
        .flat_map(|m| [Some(m.agent_id.as_str()), m.reports_to.as_deref()])
        .flatten()
        .filter(|id| *id != USER_NODE && !known(id))
        .collect();
    gone.sort_unstable();
    gone.dedup();
    if !gone.is_empty() {
        let mut one = finding("UNKNOWN_MEMBER", "组织架构里有已经不在成员列表里的成员，安排先替他留着。".into());
        one["agentIds"] = json!(gone);
        found.push(one);
    }

    // A name this version does not have lets nobody do anything: whoever wrote it meant another tool.
    let listed = org.positions.iter().map(|p| (p, p.grants.mcp_tools.as_deref().unwrap_or_default()));
    let odd: Vec<&str> = listed.filter(|(_, tools)| tools.iter().any(|t| !is_tool(t))).map(|(p, _)| p.name.as_str()).collect();
    if !odd.is_empty() {
        let names = odd.iter().map(|name| format!("“{name}”")).collect::<Vec<_>>().join("、");
        found.push(finding("UNKNOWN_MCP_TOOL", format!("职位{names}允许的 MCP 工具里，有这一版没有的名字，写了也用不上。")));
    }

    let mut lost: Vec<&str> = org.members.iter().map(|m| m.agent_id.as_str()).filter(|id| is_lost(id)).collect();
    if !lost.is_empty() {
        lost.sort_unstable();
        let lost_positions: Vec<&str> = lost.iter().filter_map(|id| position_id(id)).collect();
        let mut one = error_finding(
            "POSITION_LOST",
            "有成员的职位在组织架构里找不到了。限制生效时他们什么都不能做，请重新给他们选职位。".into(),
            &lost,
            &lost_positions,
            &[],
        );
        one["agentIds"] = json!(lost);
        found.push(one);
    }

    if !twins.is_empty() {
        // The list has the members the user added last, and only those can be given another id.
        let mut told = Vec::new();
        for (at, id) in twins.iter().enumerate().filter(|(at, id)| !twins[at + 1..].iter().any(|later| known::same(later, id))) {
            let others: Vec<String> = twins[..at].iter().filter(|o| known::same(o, id)).map(|o| format!("“{o}”")).collect();
            told.push(format!("{}和“{id}”是不同的成员，请改“{id}”：把这位成员删掉，再重新添加一次，就会有新的编号", others.join("、")));
        }
        let message = format!("有成员的编号一样，或者只差大小写，程序分不清谁是谁，限制生效时他们什么都不能做。{}。", told.join("；"));
        let twin_positions: Vec<&str> = twins.iter().filter_map(|id| position_id(id)).collect();
        let mut one = error_finding("MEMBER_ID_CLASH", message, &twins, &twin_positions, &[]);
        one["agentIds"] = json!(twins);
        found.push(one);
    }
    found
}
