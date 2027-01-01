//! Project-scoped grants for the built-in MCP tools (`PluginRegistry` of mcp/plugin-registry.ts):
//! the catalog and the grant change. Grants, usage and receipts live in `app_settings` under
//! `plugins:v1:<sha256 of the workspace>`, shared with the TypeScript kernel and the MCP process.
//! The catalog lists the MCP tools, then the project's skills; a skill reaches a prompt or the
//! MCP `match_and_load_skill` tool only while its grant matches its current revision.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::text::js_len;
use crate::error::{ApiError, ApiResult};
use crate::skills::Skill;
use crate::{repo, util};

pub(crate) const ACTIONS: [(&str, &str); 11] = [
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

/// Whether this kernel has the MCP tool.
pub fn is_tool(name: &str) -> bool {
    ACTIONS.iter().any(|(tool, _)| *tool == name)
}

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

pub(crate) fn skill_key(skill: &Skill) -> String {
    format!("skill:{}:{}", skill.source, skill.id)
}

fn skill_revision(workspace: &str, skill: &Skill) -> String {
    let scope = skill.scope.as_ref().map(|s| json!(s)).unwrap_or(Value::Null);
    hash(&json!([workspace, skill_key(skill), super::routing::js_number(skill.updated_at), skill.content, skill.is_prerequisite, scope]))
}

/// `allowedSkill`: enabled at its source and granted at its current revision.
fn allowed(state: &Value, workspace: &str, skill: &Skill) -> bool {
    skill.enabled && state["grants"][skill_key(skill)] == skill_revision(workspace, skill).as_str()
}

/// `listSkills(workspace)` with the project's grants laid over `enabled`.
pub fn granted_skills(conn: &Connection, workspace: &str, skills: Vec<Skill>) -> ApiResult<Vec<Skill>> {
    let state = load(conn, workspace)?;
    Ok(skills
        .into_iter()
        .map(|mut skill| {
            skill.enabled = allowed(&state, workspace, &skill);
            skill
        })
        .collect())
}

fn with_usage(mut item: Map<String, Value>, state: &Value, id: &str) -> Value {
    let usage = state["usage"].get(id).filter(|u| u.is_object()).cloned().unwrap_or_else(usage_defaults);
    for (k, v) in usage.as_object().into_iter().flatten() {
        item.insert(k.clone(), v.clone());
    }
    Value::Object(item)
}

fn build(workspace: &str, state: &Value, skills: &[Skill]) -> Value {
    let mut items: Vec<Value> = ACTIONS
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
            item.insert("revision".into(), json!(revision));
            item.insert("enabled".into(), json!(state["grants"][&id] == revision.as_str()));
            with_usage(item, state, &id)
        })
        .collect();
    for skill in skills {
        let id = skill_key(skill);
        let revision = skill_revision(workspace, skill);
        let scope = match skill.scope.as_deref() {
            Some("worker") => "执行成员",
            Some("supervisor") => "主控",
            _ => "主控和执行成员",
        };
        let permission = if skill.is_prerequisite {
            format!("前置提示：自动注入{scope}")
        } else {
            "按关键词或点名注入提示".to_string()
        };
        let grant = state["grants"].get(&id).and_then(Value::as_str).filter(|g| !g.is_empty());
        let mut item = Map::new();
        item.insert("id".into(), json!(id));
        item.insert("label".into(), json!(skill.name));
        item.insert("kind".into(), json!("skill"));
        item.insert("source".into(), json!(skill.source));
        item.insert("permission".into(), json!(permission));
        item.insert("revision".into(), json!(revision));
        item.insert("enabled".into(), json!(skill.enabled && grant == Some(revision.as_str())));
        if !skill.enabled {
            item.insert("blocked".into(), json!("源文件已关闭，须先在规范库或原文件启用"));
        } else if grant.is_some_and(|g| g != revision) {
            item.insert("blocked".into(), json!("内容或范围变化，需重新确认"));
        }
        items.push(with_usage(item, state, &id));
    }
    json!({"workspace": workspace, "items": items, "receipts": state["receipts"].clone()})
}

/// The workspace of a session, for listing its skills before `catalog` or `change`.
pub fn session_workspace(conn: &Connection, session_id: &str) -> ApiResult<Option<String>> {
    Ok(repo::get_session(conn, session_id)?.map(|s| s["workspacePath"].as_str().unwrap_or_default().to_string()))
}

/// `catalog`; `Ok(None)` when the session does not exist (the GET route answers 404).
pub fn catalog(conn: &Connection, session_id: &str, skills: &[Skill]) -> ApiResult<Option<Value>> {
    let Some(session) = repo::get_session(conn, session_id)? else { return Ok(None) };
    let workspace = session["workspacePath"].as_str().unwrap_or_default();
    Ok(Some(build(workspace, &load(conn, workspace)?, skills)))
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
pub fn change(conn: &mut Connection, session_id: &str, body: &Value, skills: &[Skill]) -> ApiResult<Value> {
    let Some(change) = parse_change(body) else { return Err(ApiError::conflict("权限变更格式无效", None)) };
    let workspace = workspace_of(conn, session_id)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut state = load(&tx, &workspace)?;
    let current = build(&workspace, &state, skills);
    let found = current["items"].as_array().into_iter().flatten().find(|i| i["id"] == change.id.as_str()).cloned();
    let Some(item) = found.filter(|item| item["revision"] == change.revision.as_str()) else {
        return Err(ApiError::conflict("插件或权限已变化，请刷新", None));
    };
    if change.enabled && !change.confirmed {
        return Err(ApiError::conflict("启用或扩大权限必须明确确认", None));
    }
    if let Some(blocked) = item["blocked"].as_str().filter(|b| change.enabled && b.starts_with("源文件")) {
        return Err(ApiError::conflict(blocked, None));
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
    Ok(build(&workspace, &state, skills))
}

/// `mutate`: one read-modify-write of a project's record in an immediate transaction.
fn mutate(conn: &mut Connection, workspace: &str, edit: impl FnOnce(&mut Value)) -> ApiResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut state = load(&tx, workspace)?;
    edit(&mut state);
    tx.execute(
        "INSERT OR REPLACE INTO app_settings(key,value_json,updated_at) VALUES (?,?,?)",
        params![key(workspace), state.to_string(), util::now_ms()],
    )?;
    tx.commit()?;
    Ok(())
}

/// `record`: counts one use (or refusal) of a plugin and keeps the newest 100 receipts.
pub fn record(
    conn: &mut Connection,
    workspace: &str,
    session_id: &str,
    plugin_id: &str,
    status: &str,
    elapsed_ms: f64,
    output_bytes: usize,
) -> ApiResult<()> {
    record_receipt(conn, workspace, session_id, plugin_id, status, elapsed_ms, output_bytes).map(|_| ())
}

/// Same as [`record`], returning the generated receipt id directly after the transaction commits.
pub fn record_receipt(
    conn: &mut Connection,
    workspace: &str,
    session_id: &str,
    plugin_id: &str,
    status: &str,
    elapsed_ms: f64,
    output_bytes: usize,
) -> ApiResult<String> {
    let elapsed = elapsed_ms.round().max(0.0);
    let id = util::uuid_prefix(36);
    let row = json!({"id": id, "sessionId": session_id, "pluginId": plugin_id, "at": util::now_ms(),
        "status": status, "elapsedMs": super::routing::js_number(elapsed), "outputBytes": output_bytes});
    mutate(conn, workspace, |state| {
        if !state.is_object() {
            *state = json!({"grants": {}, "usage": {}, "receipts": []});
        }
        if !state["usage"].is_object() {
            state["usage"] = json!({});
        }
        let stats = state["usage"].as_object_mut().map(|u| u.entry(plugin_id.to_string()).or_insert_with(usage_defaults));
        if let Some(stats) = stats {
            let bump = |stats: &mut Value, key: &str, by: f64| {
                stats[key] = super::routing::js_number(stats[key].as_f64().unwrap_or(f64::NAN) + by);
            };
            if status == "denied" {
                bump(stats, "denied", 1.0);
            } else {
                bump(stats, "calls", 1.0);
                if status == "failed" {
                    bump(stats, "failures", 1.0);
                }
                bump(stats, "elapsedMs", elapsed);
                bump(stats, "outputBytes", output_bytes as f64);
            }
        }
        let mut receipts = vec![row];
        receipts.extend(state["receipts"].as_array().cloned().unwrap_or_default());
        receipts.truncate(100);
        state["receipts"] = Value::Array(receipts);
    })?;
    Ok(id)
}

/// What an MCP tool call names, for the `invoke` checks.
pub struct Call<'a> {
    pub tool: &'a str,
    pub session_id: &'a str,
    pub workspace_path: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub message_id: Option<&'a str>,
}

/// The checks of `invoke` before a tool runs: the session exists, the tool is granted for its
/// project, and a named workspace, thread or message belongs to that session. A refusal is
/// recorded. Returns the session's workspace.
pub fn authorize(conn: &mut Connection, call: &Call) -> ApiResult<String> {
    let workspace = workspace_of(conn, call.session_id)?;
    let id = format!("mcp:{}", call.tool);
    let state = load(conn, &workspace)?;
    let action = ACTIONS.iter().find(|(tool, _)| *tool == call.tool).map(|(_, action)| *action);
    let granted = action.is_some_and(|action| state["grants"][&id] == tool_revision(&workspace, call.tool, action).as_str());
    let in_session = |owner: Option<Value>| owner.is_some_and(|o| o["sessionId"] == call.session_id);
    let refused = !granted
        || call.workspace_path.is_some_and(|p| p != workspace)
        || (call.tool == "inspect_and_verify" && !in_session(super::runs::get_thread(conn, call.thread_id.unwrap_or_default())?))
        || (call.tool == "read_history_message" && !in_session(repo::get_message(conn, call.message_id.unwrap_or_default())?));
    if refused {
        record(conn, &workspace, call.session_id, &id, "denied", 0.0, 0)?;
        return Err(ApiError::conflict("MCP 工具未获本项目授权或目标不属于当前会话", None));
    }
    Ok(workspace)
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
        let mut conn = util::test_conn("plugins");
        let session = repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let sid = session["id"].as_str().unwrap();
        let catalog = catalog(&conn, sid, &[]).unwrap().unwrap();
        let item = catalog["items"][6].clone();
        assert_eq!(item["id"], json!("mcp:get_repo_map"));
        assert_eq!(item["enabled"], json!(false));
        let rev = item["revision"].clone();
        let err = |r: ApiResult<Value>| r.unwrap_err().message;
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev}), &[]))
                .contains("启用或扩大权限必须明确确认")
        );
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev, "x": 1}), &[]))
                .contains("权限变更格式无效")
        );
        assert!(
            err(change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": "0".repeat(64)}), &[]))
                .contains("插件或权限已变化")
        );
        let granted =
            change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev, "confirmed": true}), &[]).unwrap();
        assert_eq!(granted["items"][6]["enabled"], json!(true));
        let withdrawn = change(&mut conn, sid, &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": rev}), &[]).unwrap();
        assert_eq!(withdrawn["items"][6]["enabled"], json!(false));
        assert!(
            err(change(&mut conn, "nope", &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": rev}), &[]))
                .contains("请提供有效会话")
        );
    }

    #[test]
    fn calls_are_checked_and_recorded() {
        let mut conn = util::test_conn("plugin-calls");
        let session = repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let sid = session["id"].as_str().unwrap().to_string();
        fn call<'a>(tool: &'a str, session_id: &'a str, workspace_path: Option<&'a str>) -> Call<'a> {
            Call { tool, session_id, workspace_path, thread_id: None, message_id: None }
        }
        assert!(authorize(&mut conn, &call("find_symbol", "", None)).unwrap_err().message.contains("请提供有效会话"));
        let refused = authorize(&mut conn, &call("find_symbol", &sid, None)).unwrap_err();
        assert_eq!(refused.message, "MCP 工具未获本项目授权或目标不属于当前会话");
        let rev = catalog(&conn, &sid, &[]).unwrap().unwrap()["items"][7]["revision"].clone();
        change(&mut conn, &sid, &json!({"id": "mcp:find_symbol", "enabled": true, "revision": rev, "confirmed": true}), &[]).unwrap();
        assert_eq!(authorize(&mut conn, &call("find_symbol", &sid, None)).unwrap(), "/w");
        assert!(authorize(&mut conn, &call("find_symbol", &sid, Some("/other"))).is_err());
        record(&mut conn, "/w", &sid, "mcp:find_symbol", "ok", 12.4, 30).unwrap();
        record(&mut conn, "/w", &sid, "mcp:find_symbol", "failed", 1.6, 0).unwrap();
        let state = load(&conn, "/w").unwrap();
        assert_eq!(state["usage"]["mcp:find_symbol"], json!({"calls": 2, "denied": 2, "failures": 1, "elapsedMs": 14, "outputBytes": 30}));
        assert_eq!(state["receipts"].as_array().unwrap().len(), 4);
        assert_eq!(state["receipts"][0]["status"], json!("failed"));
    }

    #[test]
    fn skills_join_the_catalog_with_their_grant_state() {
        let mut conn = util::test_conn("plugin-skills");
        let session = repo::ensure_default_session(&conn, "/w", "claude").unwrap();
        let sid = session["id"].as_str().unwrap().to_string();
        let skill = Skill {
            id: "skill_abc".into(),
            filename: "a.md".into(),
            name: "A".into(),
            description: String::new(),
            triggers: Vec::new(),
            content: "body".into(),
            enabled: true,
            is_prerequisite: true,
            scope: Some("worker".into()),
            source: "global",
            updated_at: 1797550078737.9548,
        };
        // JSON.stringify(["/w","skill:global:skill_abc",1797550078737.9548,"body",true,"worker"]).
        let text = r#"["/w","skill:global:skill_abc",1797550078737.9548,"body",true,"worker"]"#;
        assert_eq!(skill_revision("/w", &skill), util::hex(&Sha256::digest(text.as_bytes())));
        let item = catalog(&conn, &sid, std::slice::from_ref(&skill)).unwrap().unwrap()["items"][11].clone();
        assert_eq!(item["permission"], json!("前置提示：自动注入执行成员"));
        assert_eq!(item["enabled"], json!(false));
        let body = json!({"id": item["id"], "enabled": true, "revision": item["revision"], "confirmed": true});
        change(&mut conn, &sid, &body, std::slice::from_ref(&skill)).unwrap();
        assert!(granted_skills(&conn, "/w", vec![skill.clone()]).unwrap()[0].enabled);
        let changed = Skill { content: "new".into(), ..skill.clone() };
        let item = catalog(&conn, &sid, std::slice::from_ref(&changed)).unwrap().unwrap()["items"][11].clone();
        assert_eq!(item["blocked"], json!("内容或范围变化，需重新确认"));
        assert!(!granted_skills(&conn, "/w", vec![changed]).unwrap()[0].enabled);
        let off = Skill { enabled: false, ..skill };
        let body = json!({"id": "skill:global:skill_abc", "enabled": true, "revision": skill_revision("/w", &off), "confirmed": true});
        assert!(change(&mut conn, &sid, &body, &[off]).unwrap_err().message.starts_with("源文件已关闭"));
    }

    fn sample_skill(id: &str, source: &'static str, content: &str) -> Skill {
        Skill {
            id: id.into(),
            filename: format!("{id}.md"),
            name: "Example".into(),
            description: "desc".into(),
            triggers: vec!["example".into()],
            content: content.into(),
            enabled: true,
            is_prerequisite: false,
            scope: Some("worker".into()),
            source,
            updated_at: 1797550078737.0,
        }
    }

    // TS: plugins.test.ts — all MCP and global/workspace Skill capabilities start closed; approval binds exact project and content
    #[test]
    fn skill_grant_is_project_scoped_catalog_hides_body_and_usage_tracks_bytes() {
        let mut conn = util::test_conn("plugins-scope-body");
        let a = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("A".into()),
                workspace_path: Some("/w-a".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-a",
            "claude",
        )
        .unwrap();
        let _b = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("B".into()),
                workspace_path: Some("/w-b".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-b",
            "claude",
        )
        .unwrap();
        let sid_a = a["id"].as_str().unwrap();
        let skill = sample_skill("s1", "global", "private body");

        let cat_a = catalog(&conn, sid_a, std::slice::from_ref(&skill)).unwrap().unwrap();
        assert!(!cat_a.to_string().contains("private body"), "catalog must not expose skill body");
        let item = cat_a["items"].as_array().unwrap().iter().find(|i| i["id"] == "skill:global:s1").unwrap();
        assert_eq!(item["enabled"], json!(false));

        change(
            &mut conn,
            sid_a,
            &json!({"id": "skill:global:s1", "enabled": true, "revision": item["revision"], "confirmed": true}),
            std::slice::from_ref(&skill),
        )
        .unwrap();
        assert!(granted_skills(&conn, "/w-a", vec![skill.clone()]).unwrap()[0].enabled);
        assert!(!granted_skills(&conn, "/w-b", vec![skill.clone()]).unwrap()[0].enabled, "grant in A must not enable in B");

        record(&mut conn, "/w-a", sid_a, "skill:global:s1", "ok", 5.0, 128).unwrap();
        let u = usage(&conn, "/w-a").unwrap();
        assert!(u["outputBytes"].as_i64().unwrap_or(0) > 0, "usage outputBytes must be > 0: {u}");
    }

    // TS: plugins.test.ts — project override cannot reuse a global grant and explicit calls cannot load disabled files
    #[test]
    fn workspace_skill_override_cannot_reuse_global_grant() {
        let mut conn = util::test_conn("plugins-global-vs-ws");
        let a = repo::ensure_default_session(&conn, "/w-a", "claude").unwrap();
        let sid = a["id"].as_str().unwrap();
        let global_s = sample_skill("same_id", "global", "global body");
        let ws_s = sample_skill("same_id", "workspace", "workspace body");

        let cat1 = catalog(&conn, sid, std::slice::from_ref(&global_s)).unwrap().unwrap();
        let g_item = cat1["items"].as_array().unwrap().iter().find(|i| i["id"] == "skill:global:same_id").unwrap();
        change(
            &mut conn,
            sid,
            &json!({"id": "skill:global:same_id", "enabled": true, "revision": g_item["revision"], "confirmed": true}),
            std::slice::from_ref(&global_s),
        )
        .unwrap();

        let cat2 = catalog(&conn, sid, std::slice::from_ref(&ws_s)).unwrap().unwrap();
        let ws_item = cat2["items"].as_array().unwrap().iter().find(|i| i["id"] == "skill:workspace:same_id").unwrap();
        assert_eq!(ws_item["enabled"], json!(false), "workspace override must not inherit global grant");
        assert!(!granted_skills(&conn, "/w-a", vec![ws_s]).unwrap()[0].enabled);
    }

    // TS: plugins.test.ts — real MCP SDK handshake: 11 tools, no call before consent, same connected client blocked after revocation
    #[test]
    fn mcp_grant_revoke_and_cross_workspace_denial_are_isolated() {
        let mut conn = util::test_conn("plugins-revoke-isolate");
        let a = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("A".into()),
                workspace_path: Some("/w-a".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-a",
            "claude",
        )
        .unwrap();
        let b = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("B".into()),
                workspace_path: Some("/w-b".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-b",
            "claude",
        )
        .unwrap();
        let (sid_a, sid_b) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
        let call_a = Call { tool: "get_repo_map", session_id: sid_a, workspace_path: None, thread_id: None, message_id: None };
        let call_b = Call { tool: "get_repo_map", session_id: sid_b, workspace_path: None, thread_id: None, message_id: None };

        let rev = catalog(&conn, sid_a, &[]).unwrap().unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "mcp:get_repo_map")
            .unwrap()["revision"]
            .clone();
        change(&mut conn, sid_a, &json!({"id": "mcp:get_repo_map", "enabled": true, "revision": rev, "confirmed": true}), &[]).unwrap();
        assert_eq!(authorize(&mut conn, &call_a).unwrap(), "/w-a");
        record(&mut conn, "/w-a", sid_a, "mcp:get_repo_map", "ok", 10.0, 64).unwrap();

        // Revoking blocks further calls in workspace A.
        change(&mut conn, sid_a, &json!({"id": "mcp:get_repo_map", "enabled": false, "revision": rev}), &[]).unwrap();
        assert!(authorize(&mut conn, &call_a).is_err());

        // Workspace B is never granted and records its denial separately.
        assert!(authorize(&mut conn, &call_b).is_err());
        let ua = usage(&conn, "/w-a").unwrap();
        let ub = usage(&conn, "/w-b").unwrap();
        assert_eq!(ua["calls"], json!(1));
        assert_eq!(ua["denied"], json!(1));
        assert_eq!(ub["calls"], json!(0));
        assert_eq!(ub["denied"], json!(1));
    }

    // TS: plugins.test.ts — two database connections see grants and revocations immediately; receipts survive restart and stay bounded
    #[test]
    fn receipts_are_bounded_at_100_cross_session_message_denied_and_catalog_survives_reopen() {
        let dir = crate::util::test_dir("plugins-reopen-bound");
        let (sid_a, sid_b, msg_b, cat_before) = {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            let a = repo::create_session(
                &conn,
                repo::NewSession {
                    title: Some("A".into()),
                    workspace_path: Some("/w-a".into()),
                    supervisor_agent_id: None,
                    require_plan_approval: None,
                },
                "/w-a",
                "claude",
            )
            .unwrap();
            let b = repo::create_session(
                &conn,
                repo::NewSession {
                    title: Some("B".into()),
                    workspace_path: Some("/w-b".into()),
                    supervisor_agent_id: None,
                    require_plan_approval: None,
                },
                "/w-b",
                "claude",
            )
            .unwrap();
            let (sid_a, sid_b) = (a["id"].as_str().unwrap().to_string(), b["id"].as_str().unwrap().to_string());
            let msg_b = repo::add_message(
                &conn,
                repo::NewMessage {
                    session_id: sid_b.clone(),
                    sender_id: "user".into(),
                    sender_name: None,
                    kind: "CHAT",
                    content: "secret in B".into(),
                    attachments: Vec::new(),
                    skill_used: None,
                    source: None,
                },
            )
            .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();

            // Grant read_history_message in A, then attempt to read a message from session B.
            let rev = catalog(&conn, &sid_a, &[]).unwrap().unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == "mcp:read_history_message")
                .unwrap()["revision"]
                .clone();
            change(&mut conn, &sid_a, &json!({"id": "mcp:read_history_message", "enabled": true, "revision": rev, "confirmed": true}), &[])
                .unwrap();

            for _ in 0..101 {
                record(&mut conn, "/w-a", &sid_a, "mcp:read_history_message", "ok", 1.0, 10).unwrap();
            }
            let cross =
                Call { tool: "read_history_message", session_id: &sid_a, workspace_path: None, thread_id: None, message_id: Some(&msg_b) };
            assert!(authorize(&mut conn, &cross).is_err(), "cross-session read_history_message must be denied");

            let state = load(&conn, "/w-a").unwrap();
            let rows = state["receipts"].as_array().unwrap();
            assert_eq!(rows.len(), 100, "receipts must stay bounded at 100");
            assert_eq!(rows[0]["status"], json!("denied"), "most recent receipt must be first");
            let unique_ids: std::collections::HashSet<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
            assert_eq!(unique_ids.len(), 100, "all receipt ids must be unique");

            let cat_before = catalog(&conn, &sid_a, &[]).unwrap().unwrap();
            (sid_a, sid_b, msg_b, cat_before)
        };
        let _ = (sid_b, msg_b);
        let conn2 = crate::db::open_database(&dir).unwrap().conn;
        let cat_after = catalog(&conn2, &sid_a, &[]).unwrap().unwrap();
        assert_eq!(cat_after, cat_before, "catalog must survive database reopen");
    }
}
