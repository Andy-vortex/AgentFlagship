//! `GET /api/org`, `PUT /api/org` and `GET /api/org/presets` (packages/shared/src/org.ts). The
//! answers and `ORG_UPDATED` carry the whole organization.

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::diagnose::{self, Agent, Supervised};
use super::model::{self, Draft, Problem};
use super::store::{self, Org, OrgError, Times};
use crate::error::{ApiError, ApiResult};
use crate::orchestrator::batch_review;
use crate::repo;
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body};

/// Whether dispatch and review apply positions (blocks R3–R7). While they do not, `enforced` cannot
/// be switched on: it would tell the user that limits hold which nobody checks. The last of those
/// blocks sets it to true together with `ORG_ENFORCEABLE` in packages/ui/src/org/api.ts
/// (packages/ui/test/org-migration.test.ts compares the two).
pub const ENFORCEABLE: bool = false;

/// `OrgPresetCatalog`: the three templates, equal to `FIXTURE_ORG_PRESETS` of the interface
/// (packages/ui/test/org-migration.test.ts). They carry neither assignments nor `enforced`.
const PRESETS: &str = include_str!("../../assets/org-presets.json");

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router.route("/api/org", get(read).put(write)).route("/api/org/presets", get(presets))
}

/// `GET /api/org` → `OrgSnapshot`.
async fn read(State(state): State<Shared>) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, current(&state, ENFORCEABLE).await?))
}

/// The stored organization as `OrgSnapshot`.
pub(super) async fn current(state: &Shared, enforceable: bool) -> ApiResult<Value> {
    let agents = agents(state).await?;
    state.db.call(move |conn| Ok(snapshot(&store::load(conn)?, &agents, &supervised(conn)?, enforceable))).await
}

/// `PUT /api/org` (`PutOrgRequest`) → `OrgSnapshot`, `ORG_UPDATED` after a real change.
async fn write(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let (status, answer, event) = edit(&state, &bytes, ENFORCEABLE).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(status, answer))
}

/// `GET /api/org/presets` → `OrgPresetCatalog`.
async fn presets() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], PRESETS).into_response()
}

/// `PUT /api/org` without the socket side: the status and body of the answer, and the event to
/// send (only after a real change, once it is committed).
pub(super) async fn edit(state: &Shared, bytes: &[u8], enforceable: bool) -> ApiResult<(StatusCode, Value, Option<Value>)> {
    let request = match parse_json(bytes, "组织架构参数无效", "INVALID_ORG").map_err(|_| shape("")).and_then(parse) {
        Ok(request) => request,
        Err(problem) => return Ok(invalid(problem)),
    };
    let agents = agents(state).await?;
    let outcome = state
        .db
        .call(move |conn| {
            let sessions = supervised(conn)?;
            let Request { revision, acknowledge, draft } = request;
            let allow = |old: &Draft, new: &Draft| {
                may_enforce(old, new, &acknowledge, enforceable, |draft| diagnose::diagnose(draft, &agents, &sessions))
            };
            Ok(store::replace(conn, revision, draft, allow)
                .map(|(org, changed)| (snapshot(&org, &agents, &sessions, enforceable), changed)))
        })
        .await?;
    match outcome {
        Ok((org, changed)) => {
            let event = changed.then(|| json!({ "type": "ORG_UPDATED", "org": org }));
            Ok((StatusCode::OK, org, event))
        }
        Err(OrgError::Invalid(problem)) => Ok(invalid(problem)),
        Err(OrgError::RevisionConflict) => Err(ApiError::conflict("组织架构刚在别处改过，请刷新后再试", Some("REVISION_CONFLICT"))),
        Err(OrgError::NotReady { message, diagnostics }) => {
            Ok((StatusCode::CONFLICT, json!({ "error": message, "code": "ORG_NOT_READY", "diagnostics": diagnostics }), None))
        }
        Err(OrgError::Sql(error)) => Err(error.into()),
    }
}

/// 400 `INVALID_ORG` with the refused field (`""` for the request as a whole).
fn invalid(problem: Problem) -> (StatusCode, Value, Option<Value>) {
    (StatusCode::BAD_REQUEST, json!({ "error": problem.message, "code": "INVALID_ORG", "path": problem.path }), None)
}

struct Request {
    revision: i64,
    /// Codes of findings the user has seen and accepts.
    acknowledge: Vec<String>,
    draft: Draft,
}

fn shape(path: &str) -> Problem {
    Problem { path: path.into(), message: "内容不完整、类型不对，或有不认识的项".into() }
}

fn part<T: DeserializeOwned>(value: Option<Value>, path: &str) -> Result<T, Problem> {
    value.and_then(|value| serde_json::from_value(value).ok()).ok_or_else(|| shape(path))
}

fn list<T: DeserializeOwned>(value: Option<Value>, path: &str) -> Result<Vec<T>, Problem> {
    let items: Vec<Value> = part(value, path)?;
    items.into_iter().enumerate().map(|(i, item)| part(Some(item), &format!("{path}[{i}]"))).collect()
}

/// `PutOrgRequest`, taken apart so that a refusal names the part that is wrong. Nothing in it is
/// optional but `acknowledge`, and nothing else may be in it.
fn parse(request: Value) -> Result<Request, Problem> {
    let mut fields: Map<String, Value> = part(Some(request), "")?;
    let mut take = |name: &str| fields.remove(name);
    let revision = part(take("revision"), "revision")?;
    let acknowledge = match take("acknowledge") {
        None => Vec::new(),
        Some(codes) => list::<String>(Some(codes), "acknowledge")?,
    };
    if let Some(i) = acknowledge.iter().position(|code| !diagnose::SEVERITY.iter().any(|(known, _)| known == code)) {
        return Err(Problem { path: format!("acknowledge[{i}]"), message: "没有这项体检".into() });
    }
    let draft = Draft {
        enforced: part(take("enforced"), "enforced")?,
        rules: part(take("rules"), "rules")?,
        positions: list(take("positions"), "positions")?,
        departments: list(take("departments"), "departments")?,
        members: list(take("members"), "members")?,
    };
    if fields.is_empty() { Ok(Request { revision, acknowledge, draft }) } else { Err(shape("")) }
}

/// Ruling Q4: `enforced` goes on only by itself (so no template or import brings it along), only
/// when something applies it, and only after the user accepted every error-level finding by name.
/// While it is on, a change (a template, say) needs the same for the error-level findings it adds.
fn may_enforce(
    old: &Draft,
    new: &Draft,
    acknowledge: &[String],
    enforceable: bool,
    diagnostics: impl Fn(&Draft) -> Vec<Value>,
) -> Result<(), OrgError> {
    if !new.enforced {
        return Ok(());
    }
    if !enforceable {
        return Err(OrgError::NotReady {
            message: "这一版还不能让职位限制生效，没有保存", diagnostics: diagnostics(new)
        });
    }
    let accepted = |code: &str| acknowledge.iter().any(|known| known == code);
    if old.enforced {
        let (before, diagnostics) = (diagnostics(old), diagnostics(new));
        let added: Vec<Value> = diagnostics.iter().filter(|d| !is_known(d, &before)).cloned().collect();
        if diagnose::error_codes(&added).into_iter().all(accepted) {
            return Ok(());
        }
        return Err(OrgError::NotReady { message: "这样改会带来还没确认的严重问题，没有保存", diagnostics });
    }
    if contents(old) != contents(new) {
        let message = "先保存其他改动，再单独让职位限制生效；套用模板或导入不会顺带打开它".into();
        return Err(OrgError::Invalid(Problem { path: "enforced".into(), message }));
    }
    let diagnostics = diagnostics(new);
    if diagnose::error_codes(&diagnostics).into_iter().all(accepted) {
        return Ok(());
    }
    Err(OrgError::NotReady { message: "体检还有没确认的问题", diagnostics })
}

/// Whether `finding` was there `before`, about the same members or more.
fn is_known(finding: &Value, before: &[Value]) -> bool {
    let members = |d: &Value| d["agentIds"].as_array().cloned().unwrap_or_default();
    before.iter().any(|old| old["code"] == finding["code"] && members(finding).iter().all(|id| members(old).contains(id)))
}

/// A draft without `enforced` and without what the page writes anew each time: the numbers in
/// `sortOrder` (the order itself stays) and rows that say nothing about a member.
fn contents(draft: &Draft) -> Draft {
    let mut draft = Draft { enforced: false, ..draft.clone() };
    draft.positions.iter_mut().for_each(|p| p.sort_order = 0);
    draft.departments.iter_mut().for_each(|d| d.sort_order = 0);
    draft.members.retain(|m| {
        m.position_id.is_some()
            || m.department_id.is_some()
            || m.reports_to.is_some()
            || !m.personal_duty.is_empty()
            || m.limits != model::Limits::default()
    });
    draft
}

/// The current members as the findings see them.
async fn agents(state: &Shared) -> ApiResult<Vec<Agent>> {
    let policy = state.db.call(|conn| crate::orchestrator::store::read_policy(conn)).await?;
    let cli_review = policy["cliReviewByWorkspace"].as_object().is_some_and(|projects| projects.values().any(|on| *on == true));
    let mut agents = Vec::new();
    for agent in state.agents(None).await? {
        agents.push(Agent {
            id: agent["id"].as_str().unwrap_or_default().to_string(),
            installed: agent["installed"] == true,
            workspace: agent["kind"] == "cli",
            can_run_review: batch_review::pick_reviewer(state, Some(&agent), cli_review).await.is_some(),
        });
    }
    Ok(agents)
}

fn supervised(conn: &Connection) -> ApiResult<Vec<Supervised>> {
    let text = |session: &Value, key: &str| session[key].as_str().unwrap_or_default().to_string();
    let sessions = repo::list_sessions(conn)?;
    Ok(sessions.iter().map(|s| Supervised { session_id: text(s, "id"), agent_id: text(s, "supervisorAgentId") }).collect())
}

/// `row` as JSON with its times.
fn timed(row: impl serde::Serialize, times: &Times) -> Value {
    let mut value = serde_json::to_value(row).expect("plain data");
    value["createdAt"] = json!(times.created_at);
    value["updatedAt"] = json!(times.updated_at);
    value
}

/// `OrgSnapshot`. `enforced` says whether limits hold now: a file that has it on (from a kernel that
/// applies positions, or edited by hand) reads as off here, and the next save stores that.
fn snapshot(org: &Org, agents: &[Agent], sessions: &[Supervised], enforceable: bool) -> Value {
    let draft = &org.draft;
    let positions: Vec<Value> = draft
        .positions
        .iter()
        .map(|p| {
            let mut value = timed(p, &org.position_times[&p.id]);
            value["isPreset"] = json!(model::is_preset(&p.id));
            value["badgeShape"] = json!(org.badge_shapes[&p.id]);
            value
        })
        .collect();
    let departments: Vec<Value> = draft.departments.iter().map(|d| timed(d, &org.department_times[&d.id])).collect();
    let members: Vec<Value> = draft
        .members
        .iter()
        .map(|m| {
            let position = draft.positions.iter().find(|p| Some(&p.id) == m.position_id.as_ref());
            let department = draft.departments.iter().find(|d| Some(&d.id) == m.department_id.as_ref());
            let mut value = timed(m, &org.member_times[&m.agent_id]);
            value["positionName"] = json!(position.map(|p| &p.name));
            value["rank"] = json!(position.map(|p| p.rank));
            value["badge"] = json!(position.map(|p| &p.badge));
            value["badgeShape"] = json!(position.map(|p| org.badge_shapes[&p.id]));
            value["departmentName"] = json!(department.map(|d| &d.name));
            value["known"] = json!(agents.iter().any(|a| a.id == m.agent_id));
            value
        })
        .collect();
    json!({
        "enforced": draft.enforced && enforceable,
        "rules": draft.rules,
        "revision": org.revision,
        "updatedAt": org.updated_at,
        "positions": positions,
        "departments": departments,
        "members": members,
        "diagnostics": diagnose::diagnose(draft, agents, sessions),
    })
}
