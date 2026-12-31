//! Team templates and dispatch advice for a pending plan (team.ts, dispatch-advice.ts,
//! `teamContext` and `dispatchPreview` of orchestrator.ts). A preview is bound to the exact card,
//! members and rules it showed by a SHA-256 stamp; approval recomputes it and refuses a change.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::graph::{self, GraphOptions};
use super::lineup::{Crew, Positions};
use super::managed::supports_workspace_role;
use crate::error::{ApiError, ApiResult};
use crate::org::effective::Way;
use crate::server::Shared;
use crate::{repo, util};

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn stamp(value: &Value) -> String {
    util::hex(&Sha256::digest(value.to_string().as_bytes()))
}

/// `TeamContext`.
pub struct Context {
    /// Of all who are ready, whatever their positions say: a template gives a task as the user does who names somebody,
    /// and a member who is not to be suggested can still be named ([`team_shown`]).
    pub dispatch: Value,
    /// What positions say to the members.
    pub crew: Crew,
    pub tasks: Vec<Value>,
    pub checks: Vec<String>,
    pub reviewer: String,
    pub review_ready: bool,
    pub concurrency: i64,
}

/// `previewDispatch` (profiles come from project insights, computed in `insights.rs`).
pub fn preview_dispatch(context: &[String], tasks: &[Value], agents: &[Value], profiles: &[Value]) -> Value {
    advised(context, tasks, agents, profiles, &|_, _| None)
}

const ALL_BARRED: &str = "有空闲的成员，但按组织架构都不能推荐给这个任务。";

/// `preview_dispatch` without the members `against` names a reason for, task by task: a hint tells them and it in
/// `refused`, which is there only when somebody is on it.
fn advised(
    context: &[String],
    tasks: &[Value],
    agents: &[Value],
    profiles: &[Value],
    against: &dyn Fn(&Value, &str) -> Option<String>,
) -> Value {
    let mut ready: Vec<String> = agents
        .iter()
        .filter(|a| {
            a["isSupervisor"] != true
                && a["installed"] == true
                && a["kind"] == "cli"
                && a["status"] == "IDLE"
                && a["executablePath"].as_str().is_some_and(|p| !p.is_empty())
                && supports_workspace_role(s(a, "id"))
                && a["quota"]["remainingTokens"].as_f64().unwrap_or(1.0) > 0.0
                && a["quota"]["remainingPercent"].as_f64().unwrap_or(1.0) > 0.0
        })
        .map(|a| s(a, "id").to_string())
        .collect();
    ready.sort();
    ready.dedup();
    let hints: Vec<Value> = tasks
        .iter()
        .map(|task| {
            let mut candidates: Vec<&String> = Vec::new();
            let mut refused: Vec<Value> = Vec::new();
            for member in &ready {
                match against(task, member) {
                    Some(why) => refused.push(json!({"member": member, "message": why})),
                    None => candidates.push(member),
                }
            }
            let mut samples: Vec<&Value> =
                profiles.iter().filter(|p| p["role"] == task["role"] && candidates.iter().any(|c| p["member"] == c.as_str())).collect();
            let rate = |p: &Value| p["first"].as_f64().unwrap_or(0.0) / p["tasks"].as_f64().unwrap_or(1.0);
            samples.sort_by(|a, b| {
                rate(b)
                    .partial_cmp(&rate(a))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(b["tasks"].as_i64().cmp(&a["tasks"].as_i64()))
                    .then(s(a, "member").cmp(s(b, "member")))
            });
            let mut row = Map::new();
            row.insert("taskId".into(), task["id"].clone());
            row.insert("candidates".into(), json!(candidates));
            row.insert("samples".into(), json!(samples));
            if !refused.is_empty() {
                row.insert("refused".into(), json!(refused));
            }
            let reason = |mut row: Map<String, Value>, r: &str| {
                row.insert("reason".into(), json!(r));
                Value::Object(row)
            };
            if task["role"].as_str().is_none_or(str::is_empty) {
                return reason(row, "任务未标注角色，不跨角色推断。");
            }
            if candidates.is_empty() {
                return reason(row, if ready.is_empty() { "没有空闲且额度可用的工作区 CLI。" } else { ALL_BARRED });
            }
            let enough: Vec<&&Value> = samples.iter().filter(|p| p["tasks"].as_i64().unwrap_or(0) >= 5).collect();
            let Some(best) = enough.first() else { return reason(row, "样本不足：没有可用成员达到同角色 5 项任务。") };
            let n = |p: &Value, k: &str| p[k].as_i64().unwrap_or(0);
            if n(best, "first") * 5 < n(best, "tasks") * 4 {
                return reason(row, "一次回传率未达到 80%，不推荐。");
            }
            if let Some(second) = enough.get(1)
                && 10 * (n(best, "first") * n(second, "tasks") - n(second, "first") * n(best, "tasks"))
                    < n(best, "tasks") * n(second, "tasks")
            {
                return reason(row, "前两名一次回传率差距不足 10 个百分点，不区分优先级。");
            }
            row.insert("suggested".into(), best["member"].clone());
            reason(
                row,
                if enough.len() > 1 {
                    "一次回传率领先至少 10 个百分点。"
                } else {
                    "只有该成员达到样本门槛，不能据此认定最优。"
                },
            )
        })
        .collect();
    let stamp = stamp(&json!([context, tasks, hints]));
    json!({"stamp": stamp, "hints": hints})
}

/// `resolveDispatch`.
pub fn resolve(preview: &Value, request: &Value) -> Result<Vec<Value>, String> {
    let hints = preview["hints"].as_array().cloned().unwrap_or_default();
    let choices = request["choices"].as_array().cloned().unwrap_or_default();
    if request["stamp"] != preview["stamp"] || !request["choices"].is_array() || choices.is_empty() || choices.len() > hints.len() {
        return Err("派工建议已变化或选择无效，请刷新建议后再确认。".into());
    }
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for choice in choices {
        let row = hints.iter().find(|h| h["taskId"] == choice["taskId"] && !choice["taskId"].is_null());
        let Some(row) = row.filter(|r| r["suggested"].is_string() && !seen.contains(&r["taskId"])) else {
            return Err("任务重复或没有可采纳的建议。".into());
        };
        seen.push(row["taskId"].clone());
        let (action, member, suggested) = (s(&choice, "action"), choice.get("member").filter(|m| !m.is_null()), &row["suggested"]);
        let candidates = row["candidates"].as_array().cloned().unwrap_or_default();
        let valid = match action {
            "change" => member.is_some_and(|m| m.is_string() && candidates.contains(m) && m != suggested),
            "accept" => member == Some(suggested),
            "decline" => member.is_none(),
            _ => false,
        };
        if !valid {
            return Err("派工选择无效，请重新选择成员。".into());
        }
        let sample = row["samples"].as_array().and_then(|s| s.iter().find(|x| x["member"] == *suggested)).cloned().unwrap_or(Value::Null);
        let mut d =
            json!({"taskId": row["taskId"], "action": action, "suggested": suggested, "first": sample["first"], "tasks": sample["tasks"]});
        let chosen = if action == "accept" { Some(suggested.clone()) } else { member.cloned() };
        if let Some(m) = chosen {
            d["member"] = m;
        }
        out.push(d);
    }
    Ok(out)
}

/// `dispatchPreview` of orchestrator.ts: what is advised, of those whose position lets them be suggested (P6) and take
/// the task.
pub async fn preview(state: &Shared, session_id: &str, plan_id: &str) -> Result<Value, String> {
    let Ready { context, tasks, agents, profiles, crew } = ready(state, session_id, plan_id).await?;
    Ok(advised(&context, &tasks, &agents, &profiles, &|task, member| crew.against_member(task, member, Way::Advice)))
}

/// What a preview of a waiting plan is made from.
struct Ready {
    context: Vec<String>,
    tasks: Vec<Value>,
    /// Who is not at work, without the supervisor.
    agents: Vec<Value>,
    profiles: Vec<Value>,
    crew: Crew,
}

async fn ready(state: &Shared, session_id: &str, plan_id: &str) -> Result<Ready, String> {
    let (st, sid, pid) = (state.clone(), session_id.to_string(), plan_id.to_string());
    let (session, card, sessions, runs, crew) = state
        .db
        .call(move |conn| {
            let session = repo::get_session(conn, &sid)?;
            let card = super::store::plan_card(conn, &sid, &pid, None)?;
            let supervisor = session.as_ref().map(|found| s(found, "supervisorAgentId")).unwrap_or_default();
            let crew = Crew::read(&st, conn, supervisor, None, None, Positions::now(conn, &[]))?;
            Ok((session, card, repo::list_sessions(conn)?, repo::list_managed_runs(conn, None)?, crew))
        })
        .await
        .map_err(|e| e.message)?;
    let plan = &card["planPayload"];
    let Some(session) = session.filter(|_| plan["status"] == "PENDING") else { return Err("方案不再待确认。".into()) };
    let tasks = graph::validate(
        plan["proposedTasks"].as_array().unwrap_or(&vec![]),
        GraphOptions { strict: plan["graphVersion"] == 1, full_plan: false },
    )?;
    let workspace = s(&session, "workspacePath");
    let profiles = super::delivery::insights(workspace, &sessions, &runs)["profiles"].as_array().cloned().unwrap_or_default();
    let supervisor = s(&session, "supervisorAgentId").to_string();
    let registry = state.orchestrator.registry();
    let agents: Vec<Value> = state
        .agents(Some(supervisor.clone()))
        .await
        .map_err(|e| e.message)?
        .into_iter()
        .filter(|a| a["id"] != supervisor.as_str() && !registry.busy(s(a, "id")))
        .collect();
    let revision = match &plan["revisionCount"] {
        Value::Number(n) => n.to_string(),
        Value::Null => "undefined".into(),
        other => other.as_str().map(str::to_string).unwrap_or_else(|| other.to_string()),
    };
    let context =
        vec![session_id.to_string(), workspace.to_string(), s(&card, "id").to_string(), plan_id.to_string(), revision, supervisor];
    Ok(Ready { context, tasks, agents, profiles, crew })
}

/// `teamContext`.
pub async fn context(state: &Shared, session_id: &str, plan_id: &str) -> Result<Context, String> {
    let ready = ready(state, session_id, plan_id).await?;
    let dispatch = preview_dispatch(&ready.context, &ready.tasks, &ready.agents, &ready.profiles);
    let (sid, pid) = (session_id.to_string(), plan_id.to_string());
    let (session, card, policy) = state
        .db
        .call(move |conn| {
            Ok((repo::get_session(conn, &sid)?, super::store::plan_card(conn, &sid, &pid, None)?, super::store::read_policy(conn)?))
        })
        .await
        .map_err(|e| e.message)?;
    let session = session.ok_or("方案不再待确认。")?;
    if card["senderId"] != session["supervisorAgentId"] {
        return Err("方案主控已变化，请重新规划".into());
    }
    let reviewer = s(&session, "supervisorAgentId").to_string();
    let workspace = s(&session, "workspacePath");
    let agents = state.agents(Some(reviewer.clone())).await.map_err(|e| e.message)?;
    // The same rule as the batch review (`batch_review::pick_reviewer`, TS `teamContext`): an API
    // supervisor with a usable provider, or the installed Claude CLI where this project allows it.
    let owner = super::planner::find_agent(&agents, &reviewer).filter(|a| a["id"] == reviewer.as_str()).cloned();
    let cli_allowed = policy["cliReviewByWorkspace"][workspace] == true;
    let review_ready = super::batch_review::pick_reviewer(state, owner.as_ref(), cli_allowed).await.is_some();
    let plan = &card["planPayload"];
    let tasks = graph::validate(
        plan["proposedTasks"].as_array().unwrap_or(&vec![]),
        GraphOptions { strict: plan["graphVersion"] == 1, full_plan: false },
    )?;
    Ok(Context {
        dispatch,
        crew: ready.crew,
        tasks,
        checks: policy["approvedVerificationChecksByWorkspace"][workspace]
            .as_array()
            .map(|c| c.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        reviewer,
        review_ready,
        concurrency: policy["workerConcurrency"].as_i64().unwrap_or(3),
    })
}

const ROLES: [&str; 5] = ["implement", "docs", "design", "verify", "other"];

/// `teamCatalog`.
pub fn catalog(ctx: &Context) -> Value {
    let mut candidates: Vec<Value> = ctx.dispatch["hints"][0]["candidates"].as_array().cloned().unwrap_or_default();
    // Those first whom positions let take every task: a ready-made template would only be refused with the others.
    let kept_from =
        |id: &Value| ctx.tasks.iter().any(|t| ctx.crew.against_member(t, id.as_str().unwrap_or_default(), Way::Named).is_some());
    candidates.sort_by_key(kept_from);
    let builtins: Vec<Value> = [("solo", "单人快速修复"), ("pair", "双成员评审"), ("parallel", "多成员并行开发")]
        .iter()
        .map(|(mode, name)| {
            let parallel = *mode == "parallel";
            if candidates.is_empty() || (parallel && candidates.len() < 2) {
                return json!({"name": name, "reason": if parallel { "至少需要两名空闲执行成员" } else { "缺少空闲执行成员" }});
            }
            let size = if parallel { candidates.len().min(3) } else { 1 };
            let checks = match *mode {
                "solo" => json!(["test"]),
                "pair" => json!(["test", "typecheck"]),
                _ => json!(["test", "build"]),
            };
            let members: Vec<Value> = candidates.iter().take(size).map(|id| json!({"id": id, "roles": ROLES})).collect();
            let template = json!({"schema": "agentflagship-team-v1", "name": name, "mode": mode, "members": members,
                "routing": if parallel { "balanced" } else { "by-role" }, "acceptance": {"independent": true, "checks": checks}});
            json!({"name": name, "template": template})
        })
        .collect();
    json!({"builtins": builtins, "candidates": candidates, "checks": ctx.checks, "reviewer": ctx.reviewer})
}

fn invalid(path: &str) -> String {
    format!("模板无效：{} 格式、版本或字段不受支持。仅接受 v1、固定角色和独立验收规则。", if path.is_empty() { "根对象" } else { path })
}

fn only(v: &Value, keys: &[&str], path: &str) -> Result<(), String> {
    let o = v.as_object().ok_or_else(|| invalid(path))?;
    if let Some(extra) = o.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(invalid(if path.is_empty() { extra.clone() } else { format!("{path}.{extra}") }.as_str()));
    }
    Ok(())
}

fn unique(items: &[&str]) -> bool {
    let mut seen = items.to_vec();
    seen.sort();
    seen.dedup();
    seen.len() == items.len()
}

/// `parseTeam`: the template in schema order, with the name trimmed.
pub fn parse(value: &Value) -> Result<Value, String> {
    only(value, &["schema", "name", "mode", "members", "routing", "acceptance"], "")?;
    if value["schema"] != "agentflagship-team-v1" {
        return Err(invalid("schema"));
    }
    let name = value["name"].as_str().map(str::trim).unwrap_or_default();
    let name_ok = regex::Regex::new(r"^[\p{L}\p{N} _.·-]+$").expect("valid").is_match(name);
    if name.is_empty() || name.chars().count() > 48 || !name_ok {
        return Err(invalid("name"));
    }
    let mode = value["mode"].as_str().filter(|m| ["solo", "pair", "parallel"].contains(m)).ok_or_else(|| invalid("mode"))?;
    let members = value["members"].as_array().filter(|m| (1..=6).contains(&m.len())).ok_or_else(|| invalid("members"))?;
    let mut parsed_members = Vec::new();
    for (i, m) in members.iter().enumerate() {
        let path = format!("members.{i}");
        only(m, &["id", "roles"], &path)?;
        let id = m["id"].as_str().filter(|id| !id.is_empty() && id.chars().count() <= 48).ok_or_else(|| invalid(&format!("{path}.id")))?;
        let roles = m["roles"].as_array().filter(|r| (1..=5).contains(&r.len())).ok_or_else(|| invalid(&format!("{path}.roles")))?;
        for (j, r) in roles.iter().enumerate() {
            if !r.as_str().is_some_and(|r| ["design", "implement", "verify", "docs", "other"].contains(&r)) {
                return Err(invalid(&format!("{path}.roles.{j}")));
            }
        }
        if m.get("id").is_none() || m.get("roles").is_none() {
            return Err(invalid(&path));
        }
        parsed_members.push(json!({"id": id, "roles": roles}));
    }
    let routing = value["routing"].as_str().filter(|r| ["by-role", "balanced"].contains(r)).ok_or_else(|| invalid("routing"))?;
    let acceptance = &value["acceptance"];
    only(acceptance, &["independent", "checks"], "acceptance")?;
    if acceptance["independent"] != true {
        return Err(invalid("acceptance.independent"));
    }
    let checks = acceptance["checks"].as_array().filter(|c| (1..=3).contains(&c.len())).ok_or_else(|| invalid("acceptance.checks"))?;
    for (j, c) in checks.iter().enumerate() {
        if !c.as_str().is_some_and(|c| ["test", "typecheck", "build"].contains(&c)) {
            return Err(invalid(&format!("acceptance.checks.{j}")));
        }
    }
    let ids: Vec<&str> = parsed_members.iter().map(|m| s(m, "id")).collect();
    if !unique(&ids) {
        return Err("模板成员不能重复".into());
    }
    if ids.iter().any(|id| !supports_workspace_role(id)) {
        return Err("存在没有工作区适配的成员".into());
    }
    let check_names: Vec<&str> = checks.iter().filter_map(Value::as_str).collect();
    let roles_unique = parsed_members
        .iter()
        .all(|m| unique(&m["roles"].as_array().unwrap_or(&vec![]).iter().filter_map(Value::as_str).collect::<Vec<_>>()));
    if !unique(&check_names) || !roles_unique {
        return Err("验收检查或角色重复".into());
    }
    if (mode == "parallel") != (parsed_members.len() >= 2) {
        return Err("单人/双成员模式需一名执行成员，多成员并行需至少两名执行成员".into());
    }
    Ok(json!({"schema": "agentflagship-team-v1", "name": name, "mode": mode, "members": parsed_members, "routing": routing,
        "acceptance": {"independent": true, "checks": checks}}))
}

/// [`preview_team`] for the user. Refused as the approval of the same template is (`shown::check_plan`): by the same
/// question, about every task at once, each given to its member by name.
pub fn team_shown(ctx: &Context, value: &Value) -> ApiResult<Value> {
    let preview = preview_team(ctx, value).map_err(|m| ApiError::new(axum::http::StatusCode::BAD_REQUEST, m, None))?;
    let given = |a: &Value| (s(a, "taskId").to_string(), a["member"].clone());
    let locks: Map<String, Value> = preview["assignments"].as_array().into_iter().flatten().map(given).collect();
    let limits = ctx.crew.named(locks.keys().map(String::as_str)).limits(&ctx.tasks, &locks);
    if limits.is_empty() {
        return Ok(preview);
    }
    let why = format!("这个模板现在用不了。{}", limits.message(&ctx.tasks));
    Err(ApiError::conflict(why, Some(limits.code())).with("refusals", limits.refused))
}

/// `previewTeam`. What positions say to it is for [`team_shown`] and, at the approval, for the plan as a whole.
pub fn preview_team(ctx: &Context, value: &Value) -> Result<Value, String> {
    let template = parse(value)?;
    let members = template["members"].as_array().cloned().unwrap_or_default();
    if members.iter().any(|m| m["id"] == ctx.reviewer.as_str()) {
        return Err("复核人不得参与交付".into());
    }
    if !ctx.review_ready {
        return Err("独立主控复核不可用，请核对当前主控及项目授权。模板不会自动授权。".into());
    }
    let missing: Vec<&str> = template["acceptance"]["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|c| !ctx.checks.iter().any(|x| x == c))
        .collect();
    if !missing.is_empty() {
        return Err(format!("本项目尚未授权验收检查：{}。请先在路由设置核对，模板不会自动授权。", missing.join("、")));
    }
    let hints = ctx.dispatch["hints"].as_array().cloned().unwrap_or_default();
    let unavailable: Vec<&str> = members
        .iter()
        .filter(|m| !hints.iter().all(|h| h["candidates"].as_array().is_some_and(|c| c.contains(&m["id"]))))
        .map(|m| s(m, "id"))
        .collect();
    if !unavailable.is_empty() {
        return Err(format!("成员未就绪或额度不足：{}", unavailable.join("、")));
    }
    let mut used: Vec<(String, i64)> = Vec::new();
    let count = |used: &Vec<(String, i64)>, id: &str| used.iter().find(|(m, _)| m == id).map_or(0, |(_, n)| *n);
    let mut assignments = Vec::new();
    for task in &ctx.tasks {
        let hint = hints.iter().find(|h| h["taskId"] == task["id"]);
        let role = task["role"].as_str().filter(|r| !r.is_empty()).unwrap_or("other");
        let mut matching: Vec<&Value> =
            members.iter().filter(|m| m["roles"].as_array().is_some_and(|r| r.iter().any(|x| x == role))).collect();
        let Some(hint) = hint.filter(|_| !matching.is_empty()) else {
            return Err(format!("任务 {} 缺少匹配角色：{role}", s(task, "id")));
        };
        if template["routing"] == "balanced" {
            matching.sort_by_key(|m| count(&used, s(m, "id")));
        }
        let member = s(matching[0], "id").to_string();
        let n = count(&used, &member);
        used.retain(|(m, _)| *m != member);
        used.push((member.clone(), n + 1));
        let sample =
            hint["samples"].as_array().and_then(|x| x.iter().find(|p| p["member"] == member.as_str() && p["role"] == role)).cloned();
        let recommended = sample.as_ref().is_some_and(|p| p["tasks"].as_i64().unwrap_or(0) >= 5)
            && hint["suggested"] == member.as_str()
            && ctx.crew.against_member(task, &member, Way::Advice).is_none();
        assignments.push(json!({"taskId": task["id"], "member": member, "role": role,
            "first": sample.as_ref().map_or(json!(0), |p| p["first"].clone()), "tasks": sample.as_ref().map_or(json!(0), |p| p["tasks"].clone()), "recommended": recommended}));
    }
    let mut warnings = Vec::new();
    if template["mode"] == "parallel" {
        if ctx.concurrency < 2 {
            warnings.push("项目并发上限为 1，实际串行。");
        }
        let mut starters: Vec<&str> = assignments
            .iter()
            .zip(&ctx.tasks)
            .filter(|(_, t)| t["dependsOn"].as_array().is_none_or(Vec::is_empty))
            .map(|(a, _)| s(a, "member"))
            .collect();
        starters.sort();
        starters.dedup();
        if starters.len() < 2 {
            warnings.push("当前依赖和角色不足以同时起跑两名成员，按任务图排队。");
        }
    }
    let required = ctx.checks.clone();
    let stamp = stamp(&json!([ctx.dispatch["stamp"], ctx.reviewer, template, assignments, required, ctx.concurrency]));
    Ok(
        json!({"template": template, "stamp": stamp, "reviewer": ctx.reviewer, "assignments": assignments, "required": required, "warnings": warnings}),
    )
}

/// `confirmTeam`.
pub fn confirm(ctx: &Context, value: &Value) -> Result<Value, String> {
    let valid = value.as_object().is_some_and(|o| o.len() == 2 && o.contains_key("template"))
        && value["stamp"].as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    if !valid {
        return Err("团队模板确认缺少有效预览".into());
    }
    let preview = preview_team(ctx, &value["template"])?;
    if value["stamp"] != preview["stamp"] {
        return Err("方案、成员、项目历史或验收规则已变化，请重新预览模板".into());
    }
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        let tasks = vec![json!({"id": "core", "role": "implement"}), json!({"id": "docs", "role": "docs", "dependsOn": ["core"]})];
        let agents = vec![json!({"id": "codex", "installed": true, "kind": "cli", "status": "IDLE", "executablePath": "/bin/codex"})];
        let dispatch = preview_dispatch(&["s".into()], &tasks, &agents, &[]);
        Context {
            dispatch,
            crew: Crew::default(),
            tasks,
            checks: vec!["test".into()],
            reviewer: "claude".into(),
            review_ready: true,
            concurrency: 3,
        }
    }

    #[test]
    fn a_solo_template_assigns_every_task_and_is_confirmed_by_its_stamp() {
        let ctx = ctx();
        assert_eq!(ctx.dispatch["hints"][0]["reason"], "样本不足：没有可用成员达到同角色 5 项任务。");
        let template = json!({"schema": "agentflagship-team-v1", "name": " 单人 ", "mode": "solo", "members": [{"id": "codex", "roles": ["implement", "docs"]}],
            "routing": "by-role", "acceptance": {"independent": true, "checks": ["test"]}});
        let preview = preview_team(&ctx, &template).unwrap();
        assert_eq!(preview["template"]["name"], "单人");
        assert_eq!(preview["assignments"].as_array().unwrap().len(), 2);
        assert!(confirm(&ctx, &json!({"template": template, "stamp": preview["stamp"]})).is_ok());
        let stale = json!({"template": template, "stamp": "0".repeat(64)});
        assert_eq!(confirm(&ctx, &stale).unwrap_err(), "方案、成员、项目历史或验收规则已变化，请重新预览模板");
        assert_eq!(catalog(&ctx)["builtins"][0]["template"]["mode"], "solo");
    }

    #[test]
    fn templates_are_checked_strictly() {
        let ctx = ctx();
        let err = parse(&json!({"schema": "agentflagship-team-v2"})).unwrap_err();
        assert!(err.starts_with("模板无效："));
        let mut t = json!({"schema": "agentflagship-team-v1", "name": "x", "mode": "solo", "members": [{"id": "claude", "roles": ["implement"]}],
            "routing": "by-role", "acceptance": {"independent": true, "checks": ["test"]}});
        assert_eq!(preview_team(&ctx, &t).unwrap_err(), "复核人不得参与交付");
        t["members"][0]["id"] = json!("goose");
        assert_eq!(preview_team(&ctx, &t).unwrap_err(), "存在没有工作区适配的成员");
        t["members"][0]["id"] = json!("codex");
        t["acceptance"]["checks"] = json!(["build"]);
        assert!(preview_team(&ctx, &t).unwrap_err().starts_with("本项目尚未授权验收检查：build"));
    }

    #[test]
    fn n15_team_presets_round_trip_and_recommendations_require_evidence_and_thresholds() {
        let agents = ["claude", "codex", "gemini"]
            .into_iter()
            .map(|id| {
                json!({
                    "id": id, "isSupervisor": id == "claude", "installed": true, "kind": "cli",
                    "name": id, "displayName": id, "status": "IDLE", "executablePath": format!("/fixture/{id}")
                })
            })
            .collect::<Vec<_>>();
        let tasks = vec![json!({"id": "code", "role": "implement"}), json!({"id": "guide", "role": "docs"})];
        let make_ctx = |n: i64| {
            let sample = json!({"role": "implement", "member": "codex", "tasks": n, "first": n, "returned": n, "retried": 0, "timed": 0, "medianMs": null});
            let dispatch = preview_dispatch(&["session".into(), "repo".into(), "card".into(), "0".into()], &tasks, &agents, &[sample]);
            Context {
                dispatch,
                crew: Crew::default(),
                tasks: tasks.clone(),
                checks: vec!["test".into(), "typecheck".into(), "build".into()],
                reviewer: "claude".into(),
                review_ready: true,
                concurrency: 3,
            }
        };

        // 3 portable presets round-trip via parse without leaking project paths/history/credentials
        let builtins = catalog(&make_ctx(4))["builtins"].as_array().unwrap().clone();
        for (i, b) in builtins.iter().enumerate() {
            let team = &b["template"];
            let raw = team.to_string();
            assert_eq!(parse(&serde_json::from_str::<Value>(&raw).unwrap()).unwrap(), *team);
            for forbidden in ["fixture", "workspace", "session", "samples", "token", "key", "stamp"] {
                assert!(!raw.contains(forbidden), "preset {i} leaked {forbidden}");
            }
            let preview = preview_team(&make_ctx(4), team).unwrap();
            assert_eq!(preview["assignments"].as_array().unwrap().len(), 2);
            let distinct: std::collections::HashSet<&str> =
                preview["assignments"].as_array().unwrap().iter().map(|a| a["member"].as_str().unwrap()).collect();
            assert_eq!(distinct.len(), if i == 2 { 2 } else { 1 });
            assert!(preview["assignments"].as_array().unwrap().iter().all(|a| a["recommended"] == false));
        }

        // Same-role >=5 evidence triggers recommendation only for matching role
        let mut parallel = builtins[2]["template"].clone();
        let preview5 = preview_team(&make_ctx(5), &parallel).unwrap();
        assert_eq!(
            (preview5["assignments"][0]["member"].as_str(), preview5["assignments"][0]["recommended"].as_bool()),
            (Some("codex"), Some(true))
        );
        assert_eq!(
            (preview5["assignments"][1]["member"].as_str(), preview5["assignments"][1]["recommended"].as_bool()),
            (Some("gemini"), Some(false))
        );
        // Concurrency 1 triggers warning on parallel template
        let mut low_conc = make_ctx(5);
        low_conc.concurrency = 1;
        parallel["members"][0]["roles"] = json!(["docs"]);
        parallel["members"][1]["roles"] = json!(["implement"]);
        assert_eq!(preview_team(&low_conc, &parallel).unwrap()["warnings"].as_array().unwrap().len(), 1);

        // Missing role, unavailable member, review_ready=false, and extra confirm fields rejected
        let solo = &builtins[0]["template"];
        assert!(preview_team(&Context { review_ready: false, ..make_ctx(4) }, solo).unwrap_err().contains("独立主控"));
        let mut no_docs = solo.clone();
        no_docs["members"][0]["roles"] = json!(["implement"]);
        assert!(preview_team(&make_ctx(4), &no_docs).unwrap_err().contains("缺少匹配角色"));
        let mut unavail = solo.clone();
        unavail["members"][0]["id"] = json!("aider");
        assert!(preview_team(&make_ctx(4), &unavail).unwrap_err().contains("未就绪"));
        let p = preview_team(&make_ctx(4), solo).unwrap();
        assert!(confirm(&make_ctx(4), &json!({"template": solo, "stamp": p["stamp"], "assignments": []})).unwrap_err().contains("预览"));
    }

    #[test]
    fn n15_dispatch_advice_thresholds_filtering_and_resolve_validation() {
        let mk_agent = |id: &str| json!({"id": id, "installed": true, "kind": "cli", "status": "IDLE", "executablePath": "/fixture"});
        let members = vec![mk_agent("codex"), mk_agent("gemini")];
        let task = json!({"id": "api", "role": "implement"});
        let prof =
            |member: &str, first: i64, tasks: i64, role: &str| json!({"member": member, "first": first, "tasks": tasks, "role": role});
        let propose = |rows: &[Value]| preview_dispatch(&["current".into()], std::slice::from_ref(&task), &members, rows);

        // <5 tasks or <80% -> no suggestion; cross-role ignored; missing role -> no suggestion
        assert!(propose(&[prof("codex", 4, 4, "implement")])["hints"][0].get("suggested").is_none());
        assert!(propose(&[prof("codex", 3, 5, "implement")])["hints"][0].get("suggested").is_none());
        assert_eq!(propose(&[prof("codex", 4, 5, "implement"), prof("gemini", 5, 5, "docs")])["hints"][0]["suggested"], "codex");
        assert!(
            preview_dispatch(&[], &[json!({"id": "api"})], &members, &[prof("codex", 5, 5, "implement")])["hints"][0]
                .get("suggested")
                .is_none()
        );

        // <10pp lead -> no suggestion; exact 10pp lead -> suggested
        for first in [19, 20] {
            assert!(
                propose(&[prof("codex", 5, 5, "implement"), prof("gemini", first, 20, "implement")])["hints"][0].get("suggested").is_none()
            );
        }
        assert_eq!(propose(&[prof("codex", 5, 5, "implement"), prof("gemini", 9, 10, "implement")])["hints"][0]["suggested"], "codex");

        // Excludes supervisor, uninstalled, busy, empty path, api, zero quota, unknown id
        for patch in [
            json!({"isSupervisor": true}),
            json!({"installed": false}),
            json!({"status": "BUSY"}),
            json!({"executablePath": ""}),
            json!({"kind": "api"}),
            json!({"quota": {"remainingTokens": 0}}),
            json!({"quota": {"remainingPercent": 0}}),
            json!({"id": "unknown"}),
        ] {
            let mut a = mk_agent("codex");
            for (k, v) in patch.as_object().unwrap() {
                a[k] = v.clone();
            }
            let id = a["id"].as_str().unwrap().to_string();
            assert_eq!(
                preview_dispatch(&[], std::slice::from_ref(&task), &[a], &[prof(&id, 5, 5, "implement")])["hints"][0]["candidates"],
                json!([])
            );
        }

        // resolve validation: stale stamp, invalid choices, duplicate, empty; valid accept/decline/change
        let p = preview_dispatch(
            &["current".into()],
            &[task.clone(), json!({"id": "b", "role": "implement"})],
            &members,
            &[prof("codex", 5, 5, "implement")],
        );
        let stamp = p["stamp"].as_str().unwrap();
        assert!(
            resolve(&p, &json!({"stamp": "0".repeat(64), "choices": [{"taskId": "api", "action": "accept", "member": "codex"}]})).is_err()
        );
        assert!(resolve(&p, &json!({"stamp": stamp, "choices": []})).is_err());
        let accept = json!({"taskId": "api", "action": "accept", "member": "codex"});
        assert!(resolve(&p, &json!({"stamp": stamp, "choices": [accept, accept]})).is_err());
        for bad in [
            json!({"taskId": "none", "action": "accept", "member": "codex"}),
            json!({"taskId": "api", "action": "accept", "member": "gemini"}),
            json!({"taskId": "api", "action": "change", "member": "claude"}),
            json!({"taskId": "api", "action": "change"}),
            json!({"taskId": "api", "action": "decline", "member": "codex"}),
            json!({"taskId": "api", "action": "invalid", "member": "codex"}),
        ] {
            assert!(resolve(&p, &json!({"stamp": stamp, "choices": [bad]})).is_err(), "{bad}");
        }
        let declined = resolve(&p, &json!({"stamp": stamp, "choices": [{"taskId": "api", "action": "decline"}]})).unwrap();
        assert!(declined[0].get("member").is_none());
        let changed =
            resolve(&p, &json!({"stamp": stamp, "choices": [{"taskId": "api", "action": "change", "member": "gemini"}]})).unwrap();
        assert_eq!(changed[0]["member"], "gemini");
    }

    // TS: team.test.ts — missing role, unavailable member, self-review, lost check approval and stale preview block dispatch
    #[test]
    fn team_confirm_rejects_stale_preview_when_project_evidence_changes() {
        let agents = ["claude", "codex", "gemini"]
            .into_iter()
            .map(|id| {
                json!({
                    "id": id, "isSupervisor": id == "claude", "installed": true, "kind": "cli",
                    "name": id, "displayName": id, "status": "IDLE", "executablePath": format!("/fixture/{id}")
                })
            })
            .collect::<Vec<_>>();
        let tasks = vec![json!({"id": "code", "role": "implement"}), json!({"id": "guide", "role": "docs"})];
        let make_ctx = |n: i64| {
            let sample = json!({"role": "implement", "member": "codex", "tasks": n, "first": n, "returned": n, "retried": 0, "timed": 0, "medianMs": null});
            let dispatch = preview_dispatch(&["session".into(), "repo".into(), "card".into(), "0".into()], &tasks, &agents, &[sample]);
            Context {
                dispatch,
                crew: Crew::default(),
                tasks: tasks.clone(),
                checks: vec!["test".into(), "typecheck".into(), "build".into()],
                reviewer: "claude".into(),
                review_ready: true,
                concurrency: 3,
            }
        };
        let template = catalog(&make_ctx(4))["builtins"][0]["template"].clone();
        let preview = preview_team(&make_ctx(4), &template).unwrap();
        let err = confirm(&make_ctx(5), &json!({"template": template, "stamp": preview["stamp"]})).unwrap_err();
        assert!(err.contains("变化"), "{err}");
    }

    // TS: dispatch-advice.test.ts — 推荐 · 证据、项目或候选发生变化，旧选择不能继续
    #[test]
    fn dispatch_advice_stamp_changes_and_rejects_old_choice_on_evidence_context_or_candidate_change() {
        let mk_agent = |id: &str| json!({"id": id, "installed": true, "kind": "cli", "status": "IDLE", "executablePath": "/fixture"});
        let members = vec![mk_agent("codex"), mk_agent("gemini")];
        let task = json!({"id": "api", "role": "implement"});
        let prof = |member: &str, first: i64, tasks: i64| json!({"member": member, "first": first, "tasks": tasks, "role": "implement"});

        let base = preview_dispatch(&["current".into()], std::slice::from_ref(&task), &members, &[prof("codex", 5, 5)]);
        let changed_evidence = preview_dispatch(&["current".into()], std::slice::from_ref(&task), &members, &[prof("codex", 4, 5)]);
        let changed_context = preview_dispatch(&["other".into()], std::slice::from_ref(&task), &members, &[prof("codex", 5, 5)]);
        let changed_candidates = preview_dispatch(&["current".into()], std::slice::from_ref(&task), &members[..1], &[prof("codex", 5, 5)]);

        let base_stamp = base["stamp"].as_str().unwrap();
        let accept = json!({"taskId": "api", "action": "accept", "member": "codex"});
        for (label, updated) in [("evidence", changed_evidence), ("context", changed_context), ("candidates", changed_candidates)] {
            assert_ne!(updated["stamp"].as_str().unwrap(), base_stamp, "{label} must produce a distinct stamp");
            let err = resolve(&updated, &json!({"stamp": base_stamp, "choices": [accept]})).unwrap_err();
            assert!(err.contains("变化"), "{label}: {err}");
        }
    }
}
