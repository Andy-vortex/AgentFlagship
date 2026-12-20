//! The planner's JSON answer (`parsePlanJson` of planning-json.ts): strict field checks, member
//! lookup, task graph validation and the split into stages of at most twelve tasks.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::graph::{self, GraphOptions};
use super::text::{js_len, js_trim, re};

/// A plan as drafted, before it becomes a plan payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    pub plan_markdown: String,
    pub proposed_tasks: Vec<Value>,
    pub remaining_stages: Option<Vec<Vec<Value>>>,
    pub graph_version: Option<i64>,
}

static FENCED: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)^```(?:json)?\s*(.*?)\s*```$"));

fn read_text(value: &Value, field: &str, max: usize) -> Result<String, String> {
    match value.as_str() {
        Some(text) if !js_trim(text).is_empty() && js_len(text) <= max => Ok(js_trim(text).to_string()),
        _ => Err(format!("{field} 须为非空文本且不超过 {max} 字符")),
    }
}

fn read_list(value: &Value, field: &str) -> Result<Vec<String>, String> {
    match value.as_array() {
        Some(items) if items.iter().all(|i| i.as_str().is_some_and(|s| !js_trim(s).is_empty())) => {
            Ok(items.iter().map(|i| js_trim(i.as_str().unwrap_or_default()).to_string()).collect())
        }
        _ => Err(format!("{field} 须为非空文本项组成的数组")),
    }
}

fn object(value: &Value) -> Result<&Map<String, Value>, String> {
    value.as_object().ok_or_else(|| "JSON 值必须为对象".to_string())
}

fn read_task(value: &Value, index: usize, workers: &[Value]) -> Result<Value, String> {
    let task = object(value)?;
    let field = |key: &str| task.get(key).unwrap_or(&Value::Null);
    let id = read_text(field("id"), "id", 64)?;
    let role = field("role")
        .as_str()
        .filter(|r| matches!(*r, "design" | "implement" | "verify" | "docs"))
        .ok_or_else(|| format!("任务 {id} 的 role 无效"))?;
    let requested = read_text(field("agentId"), "agentId", 120)?;
    let worker = workers
        .iter()
        .find(|w| w["installed"] == true && (w["id"] == requested.as_str() || w["name"] == requested.as_str()))
        .ok_or_else(|| format!("任务 {id} 的 agentId 不在可用成员清单中"))?;
    let write_scope = read_list(field("writeScope"), "writeScope")?;
    if role == "verify" && !write_scope.is_empty() {
        return Err(format!("验证任务 {id} 的 writeScope 必须为空"));
    }
    let artifacts = match task.get("expectedArtifacts") {
        None => None,
        Some(v) => Some(read_list(v, "expectedArtifacts")?),
    };
    if artifacts.as_ref().is_some_and(|a| a.len() > 12 || a.iter().any(|x| js_len(x) > 1000)) {
        return Err(format!("任务 {id} 的 expectedArtifacts 超出长度限制"));
    }
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("role".into(), json!(role));
    out.insert("agentId".into(), worker["id"].clone());
    out.insert("agentName".into(), worker["displayName"].clone());
    out.insert("title".into(), json!(read_text(field("title"), "title", 200)?));
    out.insert("executionSpec".into(), json!(read_text(field("executionSpec"), "executionSpec", 16_000)?));
    let targets = match task.get("targetFiles") {
        None => Vec::new(),
        Some(v) => read_list(v, "targetFiles")?,
    };
    out.insert("targetFiles".into(), json!(targets));
    out.insert("writeScope".into(), json!(write_scope));
    out.insert("dependsOn".into(), json!(read_list(field("dependsOn"), "dependsOn")?));
    out.insert("acceptanceCriteria".into(), json!(read_list(field("acceptanceCriteria"), "acceptanceCriteria")?));
    if let Some(artifacts) = artifacts {
        out.insert("expectedArtifacts".into(), json!(artifacts));
    }
    out.insert("estimatedOrder".into(), json!(index + 1));
    Ok(Value::Object(out))
}

/// `parsePlanJson`. `workers` are the members the plan may name.
pub fn parse(raw: &str, workers: &[Value]) -> Result<Draft, String> {
    let trimmed = js_trim(raw);
    let body = FENCED.captures(trimmed).map_or(trimmed, |c| c.get(1).map_or("", |m| m.as_str()));
    let parsed: Value = serde_json::from_str(body).map_err(|_| "JSON 不完整或无法解析".to_string())?;
    let parsed = object(&parsed)?;
    let plan_markdown = read_text(parsed.get("planMarkdown").unwrap_or(&Value::Null), "planMarkdown", 16_000)?;
    let tasks = parsed
        .get("proposedTasks")
        .and_then(Value::as_array)
        .filter(|t| (1..=120).contains(&t.len()))
        .ok_or_else(|| "proposedTasks 须为包含 1–120 个子任务的数组".to_string())?;
    let tasks: Vec<Value> = tasks.iter().enumerate().map(|(i, t)| read_task(t, i, workers)).collect::<Result<_, _>>()?;
    let graph = graph::validate(&tasks, GraphOptions { strict: true, full_plan: true }).map_err(str::to_string)?;
    if graph.len() <= 12 {
        return Ok(Draft { plan_markdown, proposed_tasks: graph, remaining_stages: None, graph_version: Some(1) });
    }
    let mut ordered: Vec<Value> = Vec::with_capacity(graph.len());
    let mut seen: HashSet<String> = HashSet::new();
    while ordered.len() < graph.len() {
        let next = graph.iter().find(|t| {
            let id = t["id"].as_str().unwrap_or_default();
            !seen.contains(id) && t["dependsOn"].as_array().into_iter().flatten().all(|d| d.as_str().is_some_and(|d| seen.contains(d)))
        });
        let Some(task) = next else { return Err("任务图无法分阶段".into()) };
        let mut task = task.clone();
        task["estimatedOrder"] = json!(ordered.len() % 12 + 1);
        seen.insert(task["id"].as_str().unwrap_or_default().to_string());
        ordered.push(task);
    }
    let rest = ordered.split_off(12);
    let stages: Vec<Vec<Value>> = rest.chunks(12).map(<[Value]>::to_vec).collect();
    Ok(Draft { plan_markdown, proposed_tasks: ordered, remaining_stages: Some(stages), graph_version: Some(1) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workers() -> Vec<Value> {
        vec![json!({"id": "codex", "name": "codex", "displayName": "Codex CLI", "installed": true})]
    }

    fn task(id: &str, deps: &[&str]) -> Value {
        json!({"id": id, "role": "implement", "agentId": "codex", "title": "写入", "executionSpec": "做", "targetFiles": [format!("src/{id}.ts")],
               "writeScope": [format!("src/{id}.ts")], "dependsOn": deps, "acceptanceCriteria": ["存在"]})
    }

    #[test]
    fn parses_fenced_json_and_names_the_member() {
        let raw = format!("```json\n{}\n```", json!({"planMarkdown": " ## 方案 ", "proposedTasks": [task("a", &[])]}));
        let draft = parse(&raw, &workers()).unwrap();
        assert_eq!(draft.plan_markdown, "## 方案");
        assert_eq!(draft.proposed_tasks[0]["agentName"], json!("Codex CLI"));
        assert_eq!(draft.proposed_tasks[0]["estimatedOrder"], json!(1));
        assert_eq!(draft.graph_version, Some(1));
    }

    #[test]
    fn reports_the_typescript_errors() {
        let w = workers();
        assert_eq!(parse("{", &w).unwrap_err(), "JSON 不完整或无法解析");
        assert_eq!(parse("[]", &w).unwrap_err(), "JSON 值必须为对象");
        assert_eq!(parse(r#"{"planMarkdown":"x","proposedTasks":[]}"#, &w).unwrap_err(), "proposedTasks 须为包含 1–120 个子任务的数组");
        let mut bad = task("a", &[]);
        bad["agentId"] = json!("nobody");
        assert_eq!(
            parse(&json!({"planMarkdown": "x", "proposedTasks": [bad]}).to_string(), &w).unwrap_err(),
            "任务 a 的 agentId 不在可用成员清单中"
        );
        assert_eq!(
            parse(&json!({"planMarkdown": "", "proposedTasks": [task("a", &[])]}).to_string(), &w).unwrap_err(),
            "planMarkdown 须为非空文本且不超过 16000 字符"
        );
    }

    #[test]
    fn large_plans_are_split_into_stages_in_dependency_order() {
        let tasks: Vec<Value> = (0..14).map(|i| if i == 0 { task("t0", &["t13"]) } else { task(&format!("t{i}"), &[]) }).collect();
        let draft = parse(&json!({"planMarkdown": "x", "proposedTasks": tasks}).to_string(), &workers()).unwrap();
        assert_eq!(draft.proposed_tasks.len(), 12);
        assert_eq!(draft.proposed_tasks[0]["id"], json!("t1"));
        let stages = draft.remaining_stages.unwrap();
        assert_eq!(stages[0].iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["t13", "t0"]);
        assert_eq!(stages[0][1]["estimatedOrder"], json!(2));
    }

    // TS: planning-approval.test.ts — 严格模型图不能丢弃含坏依赖的任务后继续派发
    #[test]
    fn strict_graph_rejects_missing_dependency_instead_of_dropping_task() {
        let raw = json!({
            "planMarkdown": "## 方案",
            "proposedTasks": [task("valid", &[]), task("broken", &["missing"])]
        })
        .to_string();
        let err = parse(&raw, &workers()).unwrap_err();
        assert!(err.contains("不存在的任务"), "{err}");
    }
}
