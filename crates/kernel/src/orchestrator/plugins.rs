//! Project-scoped grants for the built-in MCP tools (`PluginRegistry` of mcp/plugin-registry.ts):
//! the catalog and the grant change. Grants, usage and receipts live in `app_settings` under
//! `plugins:v1:<sha256 of the workspace>`, shared with the TypeScript kernel and the MCP process.
//! The skill library is not part of the Rust kernel yet, so the catalog lists the MCP tools only.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::text::js_len;
use crate::error::{ApiError, ApiResult};
use crate::{repo, util};

const ACTIONS: [(&str, &str); 11] = [
    ("match_and_load_skill", "读取本项目已授权的规范与主控前置提示"),
    ("propose_execution_plan", "创建方案；免审批会话可能直接启动执行"),
    ("dispatch_worker", "直接派发执行成员，可能写入工作树并消耗模型额度"),
    ("inspect_and_verify", "读取本会话任务的改动与验收回执"),
    ("search_conversation_history", "检索本项目会话历史和摘要"),
    ("read_history_message", "读取本会话历史原文及邻近消息"),
    ("get_repo_map", "索引项目代码并读取目录和签名"),
    ("find_symbol", "查找本项目代码符号与位置"),
    ("read_symbol_body", "读取本项目代码片段"),
    ("find_references", "查询本项目引用位置"),
    ("get_project_blueprint", "读取或重建本项目架构蓝图缓存"),
];

/// `hash`: sha256 hex of the value's JSON text.
fn hash(value: &Value) -> String {
    util::hex(&Sha256::digest(value.to_string().as_bytes()))
}

fn key(workspace: &str) -> String {
    format!("plugins:v1:{}", hash(&json!(workspace)))
}

fn tool_revision(workspace: &str, tool: &str, action: &str) -> String {
    hash(&json!([workspace, tool, action, 1]))
}

fn load(conn: &Connection, workspace: &str) -> ApiResult<Value> {
    let raw: Option<String> =
        conn.query_row("SELECT value_json FROM app_settings WHERE key=?", [key(workspace)], |r| r.get(0)).optional()?;
    Ok(match raw {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| ApiError::internal(e.to_string()))?,
        None => json!({"grants": {}, "usage": {}, "receipts": []}),
    })
}

fn usage_defaults() -> Value {
    json!({"calls": 0, "denied": 0, "failures": 0, "elapsedMs": 0, "outputBytes": 0})
}

/// `usage(workspace)`: the plugin usage counters of a project, summed over its plugins.
pub fn usage(conn: &Connection, workspace: &str) -> ApiResult<Value> {
    let state = load(conn, workspace)?;
    let mut totals = usage_defaults();
    for usage in state["usage"].as_object().into_iter().flat_map(|m| m.values()) {
        for key in ["calls", "denied", "failures", "elapsedMs", "outputBytes"] {
            let sum = totals[key].as_f64().unwrap_or(0.0) + usage[key].as_f64().unwrap_or(f64::NAN);
            totals[key] = super::routing::js_number(sum);
        }
    }
    Ok(totals)
}

fn workspace_of(conn: &Connection, session_id: &str) -> ApiResult<String> {
    let session = repo::get_session(conn, session_id)?.ok_or_else(|| ApiError::conflict("请提供有效会话", None))?;
    Ok(session["workspacePath"].as_str().unwrap_or_default().to_string())
}

fn build(workspace: &str, state: &Value) -> Value {
    let items: Vec<Value> = ACTIONS
        .iter()
        .map(|(tool, action)| {
            let id = format!("mcp:{tool}");
            let revision = tool_revision(workspace, tool, action);
            let mut item = Map::new();
            item.insert("id".into(), json!(id));
            item.insert("label".into(), json!(tool));
            item.insert("kind".into(), json!("mcp"));
            item.insert("source".into(), json!("builtin"));
            item.insert("permission".into(), json!(action));
            item.insert("enabled".into(), json!(state["grants"][&id] == revision.as_str()));
            item.insert("revision".into(), json!(revision));
            let usage = state["usage"].get(&id).filter(|u| u.is_object()).cloned().unwrap_or_else(usage_defaults);
            for (k, v) in usage.as_object().into_iter().flatten() {
                item.insert(k.clone(), v.clone());
            }
            Value::Object(item)
        })
        .collect();
    json!({"workspace": workspace, "items": items, "receipts": state["receipts"].clone()})
}

/// `catalog`; `Ok(None)` when the session does not exist (the GET route answers 404).
pub fn catalog(conn: &Connection, session_id: &str) -> ApiResult<Option<Value>> {
    let Some(session) = repo::get_session(conn, session_id)? else { return Ok(None) };
    let workspace = session["workspacePath"].as_str().unwrap_or_default();
    Ok(Some(build(workspace, &load(conn, workspace)?)))
}

struct Change {
    id: String,
    enabled: bool,
    revision: String,
    confirmed: bool,
}

/// The strict body check of `change` (zod `.strict()`).
fn parse_change(body: &Value) -> Option<Change> {
    let map = body.as_object()?;
    if map.keys().any(|k| !matches!(k.as_str(), "id" | "enabled" | "revision" | "confirmed")) {
        return None;
    }
    let id = map.get("id")?.as_str().filter(|s| (1..=256).contains(&js_len(s)))?;
    let enabled = map.get("enabled")?.as_bool()?;
    let revision = map.get("revision")?.as_str().filter(|s| js_len(s) == 64)?;
    let confirmed = match map.get("confirmed") {
        None => false,
        Some(v) => v.as_bool()?,
    };
    Some(Change { id: id.into(), enabled, revision: revision.into(), confirmed })
}

/// `change`: grants or withdraws one item and returns the new catalog. Errors are 409s.
pub fn change(conn: &mut Connection, session_id: &str, body: &Value) -> ApiResult<Value> {
    let Some(change) = parse_change(body) else { return Err(ApiError::conflict("权限变更格式无效", None)) };
    let workspace = workspace_of(conn, session_id)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut state = load(&tx, &workspace)?;
    let current = build(&workspace, &state);
    let found = current["items"].as_array().into_iter().flatten().find(|i| i["id"] == change.id.as_str());
    if !found.is_some_and(|item| item["revision"] == change.revision.as_str()) {
        return Err(ApiError::conflict("插件或权限已变化，请刷新", None));
    }
    if change.enabled && !change.confirmed {
        return Err(ApiError::conflict("启用或扩大权限必须明确确认", None));
    }
    if !state["grants"].is_object() {
        state["grants"] = json!({});
    }
    if let Some(grants) = state["grants"].as_object_mut() {
        if change.enabled {
            grants.insert(change.id.clone(), json!(change.revision));
        } else {
            grants.remove(&change.id);
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO app_settings(key,value_json,updated_at) VALUES (?,?,?)",
        params![key(&workspace), state.to_string(), util::now_ms()],
    )?;
    tx.commit()?;
    Ok(build(&workspace, &state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revisions_and_keys_hash_the_json_like_javascript() {
        // sha256 of the JSON text `["/w","get_repo_map","索引项目代码并读取目录和签名",1]`.
        let text = json!(["/w", "get_repo_map", "索引项目代码并读取目录和签名", 1]).to_string();
        assert_eq!(text, r#"["/w","get_repo_map","索引项目代码并读取目录和签名",1]"#);
        assert_eq!(key("/w"), format!("plugins:v1:{}", util::hex(&Sha256::digest(br#""/w""#))));
    }

    #[test]
    fn grants_follow_the_typescript_rules() {
        let mut conn = crate::db::open_database(&util::test_dir("plugins")).unwrap().conn;
        let session = repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let sid = session["id"].as_str().unwrap();
        let catalog = catalog(&conn, sid).unwrap().unwrap();
        let item = catalog["items"][6].clone();
        assert_eq!(item["id"], json!("mcp:get_repo_map"));
        assert_eq!(item["enabled"], json!(false));
        let rev = item["revision"].clone();
        let err = |r: ApiResult<Value>| r.unwrap_err().message;
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev})))
                .contains("启用或扩大权限必须明确确认")
        );
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev, "x": 1})))
                .contains("权限变更格式无效")
        );
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": "0".repeat(64)})))
                .contains("插件或权限已变化")
        );
        let granted =
            change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev, "confirmed": true})).unwrap();
        assert_eq!(granted["items"][6]["enabled"], json!(true));
        let withdrawn = change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": rev})).unwrap();
        assert_eq!(withdrawn["items"][6]["enabled"], json!(false));
        assert!(
            err(change(&mut conn, "nope", &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": rev})))
                .contains("请提供有效会话")
        );
    }
}
