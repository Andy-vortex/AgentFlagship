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
use serde_json::{Map, Value, json};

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

/// `tally` of shared/accounting.ts, reduced to the totals a project card needs: one slot per
/// call id (the last update wins), priced only for API calls with an API-reported usage.
fn tally(calls: &[Value]) -> Map<String, Value> {
    let mut unique: Vec<&Value> = Vec::new();
    for call in calls {
        match unique.iter().position(|c| c["id"] == call["id"]) {
            Some(i) => unique[i] = call,
            None => unique.push(call),
        }
    }
    let (mut input, mut output, mut unpriced, mut missing, mut estimated) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut amounts: Map<String, Value> = Map::new();
    for e in &unique {
        let (i, o) = (e["input"].as_f64(), e["output"].as_f64());
        input += i.unwrap_or(0.0);
        output += o.unwrap_or(0.0);
        if i.is_none() || o.is_none() {
            missing += 1.0;
        }
        if e["source"] == "estimated" || e["source"] == "mixed" {
            estimated += 1.0;
        }
        let rate = &e["rate"];
        match (rate.is_object(), i, o) {
            (true, Some(i), Some(o)) if e["channel"] == "api" && e["source"] == "api" => {
                let amount = (rate["inputPerMillion"].as_f64().unwrap_or(f64::NAN) * i
                    + rate["outputPerMillion"].as_f64().unwrap_or(f64::NAN) * o)
                    / 1e6;
                let currency = rate["currency"].as_str().unwrap_or_default().to_string();
                let sum = amounts.get(&currency).and_then(Value::as_f64).unwrap_or(0.0) + amount;
                amounts.insert(currency, js_number(sum));
            }
            _ => unpriced += 1.0,
        }
    }
    let mut out = Map::new();
    out.insert("calls".into(), json!(unique.len()));
    for (k, v) in [("input", input), ("output", output), ("estimated", estimated), ("missing", missing), ("unpriced", unpriced)] {
        out.insert(k.into(), js_number(v));
    }
    out.insert("amounts".into(), Value::Object(amounts));
    out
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
        "SELECT id,session_id,json_extract(plan_payload_json,'$.planId') AS plan_id FROM messages WHERE type IN \
         ('PLAN_APPROVAL_CARD','SUPERVISOR_PLAN') AND CASE WHEN json_valid(plan_payload_json) THEN \
         json_extract(plan_payload_json,'$.status')='PENDING' ELSE 0 END ORDER BY timestamp DESC,rowid DESC",
    )?;
    let pending: Vec<(String, String, Option<String>)> = stmt
        .query_map([], |r| {
            let plan: rusqlite::types::Value = r.get(2)?;
            let plan = match plan {
                rusqlite::types::Value::Text(t) => Some(t),
                _ => None,
            };
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, plan))
        })?
        .collect::<Result<_, _>>()?;
    let mut seen: Vec<(String, String)> = Vec::new();
    for (message, session, plan) in pending {
        let (Some(s), Some(plan)) = (by_id(&session), plan.filter(|p| !p.is_empty())) else { continue };
        let id = (s["id"].as_str().unwrap_or_default().to_string(), plan.clone());
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if let Some(i) = card_for(&mut cards, &workspace(s)) {
            let approval = json!({"sessionId": s["id"], "planId": plan, "messageId": message});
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
        let calls = run["calls"].as_array().filter(|c| !c.is_empty());
        let usage = &mut card["usage"];
        let Some(calls) = calls else {
            add(usage, "runsWithoutUsage", 1.0);
            continue;
        };
        let sum = tally(calls);
        add(usage, "calls", sum["calls"].as_f64().unwrap_or(0.0));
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

/// `withPluginUsage`: merges stay listed only while their target still allows them, and each
/// card gets its plugin usage totals.
async fn finish(state: &Shared, (mut board, merging): (Value, Vec<Value>)) -> ApiResult<Response> {
    let live = delivery::live_all(&merging).await;
    let allowed: Vec<Value> = live.into_iter().filter(|r| r["integration"] == "pending").map(|r| r["runId"].clone()).collect();
    let paths: Vec<String> =
        board["projects"].as_array().into_iter().flatten().map(|c| c["path"].as_str().unwrap_or_default().to_string()).collect();
    let usage = state.db.call(move |conn| paths.iter().map(|p| plugins::usage(conn, p)).collect::<ApiResult<Vec<Value>>>()).await?;
    for (card, usage) in board["projects"].as_array_mut().into_iter().flatten().zip(usage) {
        card["pluginUsage"] = usage;
        if let Some(merges) = card["merges"].as_array_mut() {
            merges.retain(|m| allowed.contains(&m["runId"]));
        }
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(board)).into_response())
}

async fn overview_route(State(state): State<Shared>) -> ApiResult<Response> {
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

    #[test]
    fn tally_keeps_the_last_update_of_each_call_and_prices_api_calls_only() {
        let rate = json!({"asOf": "x", "currency": "USD", "inputPerMillion": 2, "outputPerMillion": 4});
        let calls = [
            json!({"id": "a", "channel": "api", "source": "api", "input": 1, "output": 1, "rate": rate}),
            json!({"id": "a", "channel": "api", "source": "api", "input": 1_000_000, "output": 500_000, "rate": rate}),
            json!({"id": "b", "channel": "cli", "source": "estimated", "input": 10}),
        ];
        let sum = tally(&calls);
        assert_eq!(sum["calls"], 2);
        assert_eq!(sum["input"], 1_000_010);
        assert_eq!(sum["output"], 500_000);
        assert_eq!(sum["missing"], 1);
        assert_eq!(sum["estimated"], 1);
        assert_eq!(sum["unpriced"], 1);
        assert_eq!(sum["amounts"]["USD"], 4);
    }
}
