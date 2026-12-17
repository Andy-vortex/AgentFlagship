//! The tool list of `--mcp-stdio` and the argument check of each call.
//!
//! The names and input schemas are the contract's (`docs/kernel-contract/mcp-tools.json`, read at
//! build time, so the list cannot drift from it); the descriptions and the order are those of
//! mcp/mcp-server.ts. Arguments are checked the way the MCP SDK checks them with zod 3: every
//! problem is reported as `<message> at <path>`, unknown keys are dropped, defaults are filled in.

use std::sync::OnceLock;

use serde_json::{Map, Value, json};

const CONTRACT: &str = include_str!("../../../../docs/kernel-contract/mcp-tools.json");

/// Registration order and descriptions of mcp-server.ts.
const TOOLS: [(&str, &str); 11] = [
    (
        "match_and_load_skill",
        "检索 ~/.agenthub/skills/*.md 及当前工作区 .agenthub/skills/*.md 技能库，返回最匹配的 SOP 思考框架与生效中的前置技能。",
    ),
    ("propose_execution_plan", "在方案确认模式下向指挥舱提交完善后的《技术执行方案书》与子任务拆解清单，等待用户确认拍板。"),
    ("dispatch_worker", "为子 Agent 分配独立工作区与 Git Worktree，以纯净无 MCP 模式启动并执行子任务。"),
    ("inspect_and_verify", "子 Agent 执行完成后抓取工作区 git diff 与校验输出；若未达标可触发最多 3 次自动返工，达标则生成验收回执。"),
    (
        "search_conversation_history",
        "从 ~/.agenthub/history.db 全量历史归档中检索早期对话原文（支持 FTS5 全文检索、时间提示如“昨天”“12月6日”及同工作区跨会话检索），用于精确找回被压缩摘要省略的历史记录。",
    ),
    ("read_history_message", "根据 search_conversation_history 返回的 messageId 读取历史对话的完整未截断原文及其前后邻近问答上下文。"),
    (
        "get_repo_map",
        "获取工作区增量 AST 代码骨架图（文件路径、核心函数/类/接口签名与精准行号），用于以极低 Token 快速把握项目全貌而不必整文件读取。",
    ),
    ("find_symbol", "按符号名称、类方法（如 Orchestrator.buildWorkerPrompt）或关键词检索定义所在文件路径、精确起止行号与签名。"),
    ("read_symbol_body", "精准读取指定文件中目标函数/类/接口本身或起止行号范围内的带行号源码切片（避免读取整文件浪费 Token）。"),
    ("find_references", "查找某个符号在工作区中的全部定义位置、模块 import 依赖边及各处引用行号与代码片段。"),
    (
        "get_project_blueprint",
        "获取工作区持久化项目架构蓝图（技术栈、包管理器、标准 build/typecheck/test/dev 脚本、模块目录入口及已置顶工程避坑规范）。",
    ),
];

fn schemas() -> &'static Map<String, Value> {
    static SCHEMAS: OnceLock<Map<String, Value>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        let contract: Value = serde_json::from_str(CONTRACT).unwrap_or(Value::Null);
        let mut map = Map::new();
        for tool in contract["tools"].as_array().into_iter().flatten() {
            if let Some(name) = tool["name"].as_str() {
                map.insert(name.to_string(), tool["inputSchema"].clone());
            }
        }
        map
    })
}

/// The `tools/list` answer.
pub fn list() -> Value {
    let tools: Vec<Value> = TOOLS
        .iter()
        .map(|(name, description)| {
            json!({"name": name, "description": description, "inputSchema": schemas().get(*name).cloned().unwrap_or(Value::Null),
                "execution": {"taskSupport": "forbidden"}})
        })
        .collect();
    json!({ "tools": tools })
}

pub fn known(name: &str) -> bool {
    TOOLS.iter().any(|(tool, _)| *tool == name)
}

/// zod's name for the type of a value.
fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `getDotPath` of the SDK: `a.b`, with array positions as `[i]`.
fn dot_path(path: &[String]) -> String {
    let mut out = String::new();
    for (i, segment) in path.iter().enumerate() {
        if i == 0 || segment.starts_with('[') {
            out.push_str(segment);
        } else {
            out.push('.');
            out.push_str(segment);
        }
    }
    out
}

struct Checker {
    issues: Vec<String>,
}

impl Checker {
    fn issue(&mut self, path: &[String], message: String) {
        self.issues.push(if path.is_empty() { message } else { format!("{message} at {}", dot_path(path)) });
    }

    /// Checks `value` against `schema`; returns the parsed value (unknown keys dropped).
    fn check(&mut self, schema: &Value, value: &Value, path: &mut Vec<String>) -> Value {
        let expected = schema["type"].as_str().unwrap_or_default();
        let fits = match expected {
            "string" => value.is_string(),
            "number" | "integer" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        };
        if !fits {
            let name = if expected == "integer" { "number" } else { expected };
            self.issue(path, format!("Expected {name}, received {}", received(value)));
            return Value::Null;
        }
        match value {
            Value::String(text) => {
                if let Some(min) = schema["minLength"].as_u64()
                    && (text.encode_utf16().count() as u64) < min
                {
                    self.issue(path, format!("String must contain at least {min} character(s)"));
                }
                value.clone()
            }
            Value::Number(n) => {
                let x = n.as_f64().unwrap_or(f64::NAN);
                if expected == "integer" && x.fract() != 0.0 {
                    self.issue(path, "Expected integer, received float".into());
                }
                if let Some(min) = schema["minimum"].as_f64()
                    && x < min
                {
                    self.issue(path, format!("Number must be greater than or equal to {}", js(min)));
                }
                if let Some(max) = schema["maximum"].as_f64()
                    && x > max
                {
                    self.issue(path, format!("Number must be less than or equal to {}", js(max)));
                }
                value.clone()
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        path.push(format!("[{i}]"));
                        let checked = self.check(&schema["items"], item, path);
                        path.pop();
                        checked
                    })
                    .collect(),
            ),
            Value::Object(fields) => self.object(schema, fields, path),
            _ => value.clone(),
        }
    }

    fn object(&mut self, schema: &Value, fields: &Map<String, Value>, path: &mut Vec<String>) -> Value {
        let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let mut out = Map::new();
        for (name, property) in schema["properties"].as_object().into_iter().flatten() {
            path.push(name.clone());
            match fields.get(name) {
                Some(value) => {
                    let checked = self.check(property, value, path);
                    out.insert(name.clone(), checked);
                }
                None => {
                    if let Some(default) = property.get("default") {
                        out.insert(name.clone(), default.clone());
                    } else if required.contains(&name.as_str()) {
                        self.issue(path, "Required".into());
                    }
                }
            }
            path.pop();
        }
        Value::Object(out)
    }
}

/// A number as JavaScript prints it in a message.
fn js(x: f64) -> String {
    if x.fract() == 0.0 { format!("{}", x as i64) } else { x.to_string() }
}

/// Checks the arguments of a call; the error is the SDK's message text.
pub fn arguments(tool: &str, args: Option<&Value>) -> Result<Value, String> {
    let empty = Value::Object(Map::new());
    let args = args.unwrap_or(&empty);
    let schema = schemas().get(tool).cloned().unwrap_or(Value::Null);
    let mut checker = Checker { issues: Vec::new() };
    let parsed = checker.check(&schema, args, &mut Vec::new());
    if checker.issues.is_empty() {
        Ok(parsed)
    } else {
        Err(format!("MCP error -32602: Input validation error: Invalid arguments for tool {tool}: {}", checker.issues.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_follows_the_contract_and_the_registration_order() {
        let listed = list();
        let names: Vec<&str> = listed["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, TOOLS.iter().map(|(n, _)| *n).collect::<Vec<_>>());
        for tool in listed["tools"].as_array().unwrap() {
            assert!(tool["inputSchema"].is_object(), "{} has its contract schema", tool["name"]);
        }
        assert_eq!(schemas().len(), TOOLS.len());
    }

    #[test]
    fn arguments_are_checked_like_the_sdk() {
        let err = arguments("find_symbol", None).unwrap_err();
        assert_eq!(
            err,
            "MCP error -32602: Input validation error: Invalid arguments for tool find_symbol: Required at session_id\nRequired at query"
        );
        let err = arguments("find_symbol", Some(&json!({"session_id": "", "query": 5}))).unwrap_err();
        assert!(err.ends_with("String must contain at least 1 character(s) at session_id\nExpected string, received number at query"));
        let err = arguments("find_symbol", Some(&json!({"session_id": "s", "query": "q", "limit": 0.5}))).unwrap_err();
        assert!(err.ends_with("Expected integer, received float at limit\nNumber must be greater than or equal to 1 at limit"));
        let err = arguments("find_symbol", Some(&json!("x"))).unwrap_err();
        assert!(err.ends_with("find_symbol: Expected object, received string"));
        let ok = arguments("find_symbol", Some(&json!({"session_id": "s", "query": "q", "extra": 1}))).unwrap();
        assert_eq!(ok, json!({"session_id": "s", "query": "q", "limit": 15}));
        let err = arguments(
            "propose_execution_plan",
            Some(&json!({"session_id": "s", "plan_markdown": "", "proposed_tasks": [{"agentId": "a", "title": 1}]})),
        )
        .unwrap_err();
        assert!(err.ends_with("Expected string, received number at proposed_tasks[0].title\nRequired at proposed_tasks[0].executionSpec"));
    }
}
