//! The project workbench (`ProjectWorkbench.overview()` / `change()` of db/workbench.ts and
//! `withPluginUsage` of server.ts): one card per project with its sessions, waiting approvals,
//! merges, run counts, model usage and plugin usage, and the open project tabs.

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::orchestrator::routing::js_number;
use crate::orchestrator::{delivery, plugins};
use crate::repo;
use crate::server::{JSON_BODY_LIMIT, Shared, read_body};

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router.route("/api/workbench", get(overview_route).patch(change_route))
}

/// A workbench action (`actionSchema`): exactly `{type:'focus', sessionId}` or `{type:'close', path}`.
pub enum Action {
    Focus(String),
    Close(String),
}

pub fn parse_action(value: &Value) -> Option<Action> {
    let object = value.as_object()?;
    let field = |name: &str| object.get(name).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let keys = |allowed: [&str; 2]| object.keys().all(|k| allowed.contains(&k.as_str()));
    match object.get("type").and_then(Value::as_str)? {
        "focus" if keys(["type", "sessionId"]) => field("sessionId").map(Action::Focus),
        "close" if keys(["type", "path"]) => field("path").map(Action::Close),
        _ => None,
    }
}

fn add(target: &mut Value, key: &str, by: f64) {
    let now = target[key].as_f64().unwrap_or(0.0);
    target[key] = js_number(now + by);
}

/// `overview()`: the cards, plus the managed runs behind pending merges for the live check.
pub fn overview(conn: &Connection) -> ApiResult<(Value, Vec<Value>)> {
    let layout = repo::workbench_layout(conn)?;
    let sessions = repo::list_sessions(conn)?;
    let by_id = |id: &str| sessions.iter().find(|s| s["id"] == id);
    let workspace = |s: &Value| s["workspacePath"].as_str().unwrap_or_default().to_string();
    let mut cards: Vec<(String, Value)> = layout
        .last
        .iter()
        .map(|(path, last)| {
            let usage = json!({"calls": 0, "input": 0, "output": 0, "amounts": {}, "unpriced": 0, "estimated": 0, "missing": 0, "runsWithoutUsage": 0});
            let card = json!({"path": path, "lastSessionId": last, "sessions": 0, "activeRuns": 0, "tasks": 0, "returned": 0,
                "approvals": [], "merges": [], "usage": usage});
            (path.clone(), card)
        })
        .collect();
    let card_for = |cards: &mut Vec<(String, Value)>, path: &str| cards.iter().position(|(p, _)| p == path);
    for session in &sessions {
        if let Some(i) = card_for(&mut cards, &workspace(session)) {
            add(&mut cards[i].1, "sessions", 1.0);
        }
    }
    let mut stmt = conn.prepare_cached(
        "SELECT id,session_id,json_extract(plan_payload_json,'$.planId') AS plan_id, \
         json_extract(plan_payload_json,'$.heldTurn') IS NOT NULL FROM messages WHERE type IN \
         ('PLAN_APPROVAL_CARD','SUPERVISOR_PLAN') AND CASE WHEN json_valid(plan_payload_json) THEN \
         json_extract(plan_payload_json,'$.status')='PENDING' ELSE 0 END ORDER BY timestamp DESC,rowid DESC",
    )?;
    let pending: Vec<(String, String, Option<String>, bool)> = stmt
        .query_map([], |r| {
            let plan: rusqlite::types::Value = r.get(2)?;
            let plan = match plan {
                rusqlite::types::Value::Text(t) => Some(t),
                _ => None,
            };
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, plan, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut seen: Vec<(String, String)> = Vec::new();
    for (message, session, plan, held) in pending {
        let (Some(s), Some(plan)) = (by_id(&session), plan.filter(|p| !p.is_empty())) else { continue };
        let id = (s["id"].as_str().unwrap_or_default().to_string(), plan.clone());
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if let Some(i) = card_for(&mut cards, &workspace(s)) {
            let mut approval = json!({"sessionId": s["id"], "planId": plan, "messageId": message});
            if held {
                approval["held"] = json!(true);
            }
            cards[i].1["approvals"].as_array_mut().expect("approvals").push(approval);
        }
    }
    let mut merging = Vec::new();
    for run in repo::list_managed_runs(conn, None)? {
        let Some(session) = by_id(run["sessionId"].as_str().unwrap_or_default()) else { continue };
        let key = run.get("workspaceKey").filter(|v| !v.is_null()).unwrap_or(&run["workspace"]);
        if key.as_str() != session["workspacePath"].as_str() {
            continue;
        }
        let Some(i) = card_for(&mut cards, &workspace(session)) else { continue };
        let card = &mut cards[i].1;
        let receipt = delivery::project(&run);
        if receipt["integration"] == "pending" {
            let merge = json!({"sessionId": session["id"], "runId": receipt["runId"], "candidate": receipt["candidate"]});
            card["merges"].as_array_mut().expect("merges").push(merge);
            merging.push(run.clone());
        }
        if receipt["reason"] == "ACTIVE" || receipt["reason"] == "RETURNED" {
            add(card, "activeRuns", 1.0);
        }
        add(card, "tasks", receipt["total"].as_f64().unwrap_or(0.0));
        add(card, "returned", receipt["completed"].as_f64().unwrap_or(0.0));
        // Streams are deduplicated inside each run only: different runs can share call ids.
        let usage = &mut card["usage"];
        let sum = &receipt["usage"];
        if sum.is_null() {
            add(usage, "runsWithoutUsage", 1.0);
            continue;
        }
        add(usage, "calls", sum["rows"].as_array().map_or(0, Vec::len) as f64);
        for k in ["input", "output", "estimated", "missing", "unpriced"] {
            add(usage, k, sum[k].as_f64().unwrap_or(0.0));
        }
        for c in ["USD", "CNY"] {
            if let Some(amount) = sum["amounts"][c].as_f64() {
                add(&mut usage["amounts"], c, amount);
            }
        }
    }
    let active = layout.active.as_ref().map(|a| a["id"].clone()).unwrap_or(json!(""));
    let projects: Vec<Value> = cards.into_iter().map(|(_, card)| card).collect();
    Ok((json!({"activeSessionId": active, "tabs": layout.tabs, "projects": projects}), merging))
}

/// `change()`: focus a session (opening its project tab) or close a project tab.
pub fn change(conn: &Connection, action: &Action) -> ApiResult<()> {
    let mut layout = repo::workbench_layout(conn)?;
    let active = layout.active.clone().ok_or_else(|| ApiError::conflict("没有可用会话", None))?;
    let mut selected = active["id"].as_str().unwrap_or_default().to_string();
    match action {
        Action::Focus(id) => {
            let session = repo::get_session(conn, id)?.ok_or_else(|| ApiError::conflict("会话不存在", None))?;
            let path = session["workspacePath"].as_str().unwrap_or_default().to_string();
            if !layout.tabs.contains(&path) {
                layout.tabs.push(path.clone());
            }
            match layout.last.iter_mut().find(|(p, _)| *p == path) {
                Some(entry) => entry.1 = id.clone(),
                None => layout.last.push((path, id.clone())),
            }
            selected = id.clone();
        }
        Action::Close(path) => {
            if active["workspacePath"].as_str() == Some(path.as_str()) {
                return Err(ApiError::conflict("请先切换到其他项目", None));
            }
            layout.tabs.retain(|t| t != path);
        }
    }
    let last: Vec<String> = layout.last.into_iter().map(|(_, id)| id).collect();
    repo::write_setting(conn, repo::LAYOUT_KEY, &json!({"active": selected, "tabs": layout.tabs, "last": last}))
}

/// `withPluginUsage`: merges stay listed only while their target still allows them, or nobody can say
/// whether it does (`unknown`), and each
/// card gets its plugin usage totals.
async fn finish(state: &Shared, (mut board, merging): (Value, Vec<Value>)) -> ApiResult<Response> {
    let live = delivery::live_all(&merging).await;
    let listed = |state: &str| live.iter().filter(|r| r["integration"] == state).map(|r| r["runId"].clone()).collect::<Vec<Value>>();
    let (allowed, unknown) = (listed("pending"), listed("unknown"));
    let paths: Vec<String> =
        board["projects"].as_array().into_iter().flatten().map(|c| c["path"].as_str().unwrap_or_default().to_string()).collect();
    let usage = state.db.call(move |conn| paths.iter().map(|p| plugins::usage(conn, p)).collect::<ApiResult<Vec<Value>>>()).await?;
    for (card, usage) in board["projects"].as_array_mut().into_iter().flatten().zip(usage) {
        card["pluginUsage"] = usage;
        if let Some(merges) = card["merges"].as_array_mut() {
            merges.retain(|m| allowed.contains(&m["runId"]) || unknown.contains(&m["runId"]));
            for merge in merges.iter_mut().filter(|m| unknown.contains(&m["runId"])) {
                merge["unknown"] = json!(true);
            }
        }
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(board)).into_response())
}

pub(crate) async fn overview_route(State(state): State<Shared>) -> ApiResult<Response> {
    let board = state.db.call(|conn| overview(conn)).await?;
    finish(&state, board).await
}

async fn change_route(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let raw = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let action = serde_json::from_slice::<Value>(&raw).ok().as_ref().and_then(parse_action);
    let Some(action) = action else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "工作台操作无效", None));
    };
    let board = state
        .db
        .call(move |conn| {
            change(conn, &action)?;
            overview(conn)
        })
        .await?;
    // The TypeScript kernel answers the PATCH without `Cache-Control`.
    let mut response = finish(&state, board).await?;
    response.headers_mut().remove(header::CACHE_CONTROL);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_parsed_strictly() {
        assert!(matches!(parse_action(&json!({"type": "focus", "sessionId": "s"})), Some(Action::Focus(id)) if id == "s"));
        assert!(matches!(parse_action(&json!({"type": "close", "path": "/w"})), Some(Action::Close(p)) if p == "/w"));
        for bad in [
            json!({"type": "nothing"}),
            json!({"type": "focus"}),
            json!({"type": "focus", "sessionId": ""}),
            json!({"type": "focus", "sessionId": "s", "x": 1}),
            json!(null),
            json!([]),
        ] {
            assert!(parse_action(&bad).is_none(), "{bad}");
        }
    }

    // TS: workbench.test.ts — usage scoped by session + path; repeated call ids, mismatched runs, missing rates and plan cards
    #[test]
    fn overview_scopes_usage_by_session_and_path_and_hides_plan_markdown() {
        let conn = crate::util::test_conn("workbench-usage-scope");
        let a = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("A".into()),
                workspace_path: Some("/w-left".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-left",
            "claude",
        )
        .unwrap();
        let b = repo::create_session(
            &conn,
            repo::NewSession {
                title: Some("B".into()),
                workspace_path: Some("/w-right".into()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            },
            "/w-right",
            "claude",
        )
        .unwrap();
        let (sid_a, sid_b) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());

        let base_call = json!({
            "id": "same", "role": "worker", "model": "test", "channel": "cli",
            "attempt": 1, "source": "cli", "status": "completed", "input": 20, "output": 4
        });
        let updated_call = json!({
            "id": "same", "role": "worker", "model": "test", "channel": "cli",
            "attempt": 1, "source": "cli", "status": "completed", "input": 25, "output": 4
        });
        let est_call = json!({
            "id": "same", "role": "worker", "model": "test", "channel": "cli",
            "attempt": 1, "source": "estimated", "status": "completed", "input": 17
        });

        for (rid, sid, ws, calls) in [
            ("r1", sid_a, "/w-left", json!([base_call, updated_call])),
            ("r2", sid_a, "/w-left", json!([base_call, updated_call])),
            ("r3", sid_b, "/w-right", json!([est_call])),
            ("orphan", sid_a, "/w-right", json!([base_call, updated_call])),
        ] {
            crate::orchestrator::runs::save_run(
                &conn,
                rid,
                &json!({
                    "sessionId": sid, "workspace": ws, "threadIds": [], "phase": "ENDED", "goal": "x", "calls": calls
                }),
            )
            .unwrap();
        }

        let plan_payload = json!({
            "planId": "plan",
            "status": "PENDING",
            "planMarkdown": "unique-body-must-not-leak",
            "proposedTasks": [{"id": "t1", "title": "test", "role": "implement"}],
            "revisionCount": 0,
            "feedbackHistory": []
        })
        .to_string();
        let held = json!({"planId": "held", "status": "PENDING", "proposedTasks": [], "heldTurn": {"supervisorId": "codex"}}).to_string();
        for sid in [sid_a, sid_b] {
            for kind in ["PLAN_APPROVAL_CARD", "SUPERVISOR_PLAN"] {
                let msg = repo::add_message(
                    &conn,
                    repo::NewMessage {
                        session_id: sid.into(),
                        sender_id: "supervisor".into(),
                        sender_name: None,
                        kind,
                        content: "unique-body-must-not-leak".into(),
                        attachments: Vec::new(),
                        skill_used: None,
                        source: None,
                    },
                )
                .unwrap();
                let mid = msg["id"].as_str().unwrap();
                conn.execute("UPDATE messages SET plan_payload_json = ? WHERE id = ?", rusqlite::params![&plan_payload, mid]).unwrap();
            }
        }
        let card = "INSERT INTO messages (id, session_id, sender_id, type, content, plan_payload_json, timestamp)
                    VALUES ('held_card', ?, 'codex', 'PLAN_APPROVAL_CARD', '', ?, 1)";
        conn.execute(card, rusqlite::params![sid_b, &held]).unwrap();

        let (board, _) = overview(&conn).unwrap();
        let projects = board["projects"].as_array().unwrap();
        let left = projects.iter().find(|p| p["path"] == "/w-left").unwrap();
        let right = projects.iter().find(|p| p["path"] == "/w-right").unwrap();

        assert_eq!(left["usage"]["input"], json!(50));
        assert_eq!(left["usage"]["calls"], json!(2));
        assert_eq!(left["usage"]["unpriced"], json!(2));
        assert_eq!(left["usage"]["amounts"], json!({}));
        assert_eq!(right["usage"]["input"], json!(17));
        assert_eq!(right["usage"]["estimated"], json!(1));
        assert_eq!(right["usage"]["missing"], json!(1));
        assert_eq!(left["approvals"].as_array().unwrap().len(), 1);
        assert_eq!(right["approvals"][0]["sessionId"], json!(sid_b));
        // A due sentence that waits to be started is told apart from a plan.
        assert_eq!([&left["approvals"][0], &right["approvals"][0]].map(|a| a.get("held")), [None, None]);
        assert_eq!(right["approvals"][1], json!({"sessionId": sid_b, "planId": "held", "messageId": "held_card", "held": true}));
        assert!(!board.to_string().contains("unique-body-must-not-leak"), "plan body leaked: {board}");
    }
}
