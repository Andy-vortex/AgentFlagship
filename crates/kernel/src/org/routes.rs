//! `GET /api/org`, `PUT /api/org`, `GET /api/org/presets`, and the export file: `GET
//! /api/org/export`, `POST /api/org/check` and `POST /api/org/import` (packages/shared/src/org.ts).
//! The answers and `ORG_UPDATED` carry the whole organization.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::Connection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::diagnose::{self, Agent, Supervised};
use super::known::{self, Renamed};
use super::model::{self, Draft, Problem};
use super::needs;
use super::pay;
use super::store::{self, Org, OrgError, Times};
use super::switched_off::told_with;
use super::transfer;
use super::unreadable;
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
    router
        .route("/api/org", get(read).put(write))
        .route("/api/org/presets", get(presets))
        .route("/api/org/export", get(export))
        .route("/api/org/check", post(check))
        .route("/api/org/import", post(import))
        .route("/api/org/switch-off", post(switch_off))
}

/// `GET /api/org` → `OrgSnapshot`.
async fn read(State(state): State<Shared>) -> ApiResult<Response> {
    Ok(json_response(StatusCode::OK, current(&state, ENFORCEABLE).await?))
}

/// The stored organization as `OrgSnapshot`.
pub(super) async fn current(state: &Shared, enforceable: bool) -> ApiResult<Value> {
    // Reads the sessions too, as they say who leads.
    let agents = match agents(state).await {
        Ok(agents) => agents,
        Err(error) => return state.db.call(move |conn| Err(unreadable::without_needs(conn, enforceable, error))).await,
    };
    let read = move |conn: &mut Connection| {
        if let Err(error) = needs::app_settings(conn) {
            return Err(unreadable::without_needs(conn, enforceable, error.into()));
        }
        let stored = unreadable::load(conn, enforceable)?;
        let old = known::old_rows(&stored.draft, &ids(&agents));
        let mut shown = snapshot(&known::settled_org(stored, &ids(&agents)), &agents, &supervised(conn)?, enforceable);
        for (id, message) in old {
            let mut one = diagnose::finding("MEMBER_OLD_ROWS", message);
            one["agentIds"] = json!([id]);
            shown["diagnostics"].as_array_mut().expect("a list").push(one);
        }
        Ok(told_with(conn, shown))
    };
    state.db.call(read).await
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

/// `POST /api/org/switch-off` → 204: the limits of an organization that cannot be read, or not be saved for a
/// position that is gone, go off (`unreadable::switch_off`). `?repair=true`: also when the switch takes no
/// writing (`unreadable::repair_switch`). Only a click of the user sends either. No event: there may be no
/// organization to send.
pub(super) async fn switch_off(State(state): State<Shared>, Query(query): Query<SwitchOffQuery>) -> ApiResult<StatusCode> {
    match query.repair.as_deref() {
        None | Some("false") => state.db.call(unreadable::switch_off).await?,
        Some("true") => state.db.call(unreadable::repair_switch).await?,
        Some(_) => return Err(ApiError::bad_request("repair 应是 true 或 false", "INVALID_ORG")),
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct SwitchOffQuery {
    pub(super) repair: Option<String>,
}

/// `GET /api/org/presets` → `OrgPresetCatalog`.
async fn presets() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], PRESETS).into_response()
}

/// `PUT /api/org` without the socket side: the status and body of the answer, and the event to
/// send (only after a real change, once it is committed).
pub(super) async fn edit(state: &Shared, bytes: &[u8], enforceable: bool) -> ApiResult<(StatusCode, Value, Option<Value>)> {
    let mut request = match parse_json(bytes, "组织架构参数无效", "INVALID_ORG").map_err(|_| shape("")).and_then(parse) {
        Ok(request) => request,
        Err(problem) => return Ok(invalid(vec![problem])),
    };
    let off = enforceable && !request.draft.enforced;
    let agents = match agents(state).await {
        // The switch can go off without what is missing here.
        Err(error) if off => return state.db.call(move |conn| Err(unreadable::off_without_needs(conn, enforceable, error))).await,
        agents => agents?,
    };
    let renamed = known::recognize(&mut request.draft.members, &ids(&agents));
    let outcome = state
        .db
        .call(move |conn| {
            if off && let Err(error) = needs::app_settings(conn) {
                return Err(unreadable::off_without_needs(conn, enforceable, error.into()));
            }
            let sessions = supervised(conn)?;
            let Request { revision, acknowledge, pay_changes, draft } = request;
            let allow = |old: &Draft, new: &Draft| {
                let old = &known::settled(old, &ids(&agents));
                may_enforce(old, new, &acknowledge, enforceable, |draft| diagnose::diagnose(draft, &agents, &sessions))?;
                pay::confirmed(old, new, &pay_changes).map_err(OrgError::PayNotConfirmed)
            };
            let done = store::replace(conn, revision, draft, allow);
            let done = unreadable::explained(conn, enforceable, done)?;
            let done = if off { unreadable::or_still_on(conn, done)? } else { done };
            Ok(done.map(|(org, changed)| (told_with(conn, snapshot(&org, &agents, &sessions, enforceable)), changed)))
        })
        .await?;
    answer(outcome, renamed)
}

/// The status and body for what `store::replace` did, and the event after a real change. The answer
/// alone says which ids of the request were stored under the member's own (`renamedMembers`).
fn answer(outcome: Result<(Value, bool), OrgError>, renamed: Vec<Renamed>) -> ApiResult<(StatusCode, Value, Option<Value>)> {
    match outcome {
        Ok((mut org, changed)) => {
            let event = changed.then(|| json!({ "type": "ORG_UPDATED", "org": org }));
            tell_renamed(&mut org, &renamed);
            Ok((StatusCode::OK, org, event))
        }
        Err(OrgError::Invalid(problems)) => Ok(invalid(problems)),
        Err(OrgError::RevisionConflict) => Err(ApiError::conflict("组织架构刚在别处改过，请刷新后再试", Some("REVISION_CONFLICT"))),
        Err(OrgError::NotReady { message, diagnostics }) => {
            Ok((StatusCode::CONFLICT, json!({ "error": message, "code": "ORG_NOT_READY", "diagnostics": diagnostics }), None))
        }
        Err(OrgError::PayNotConfirmed(differences)) => {
            let message = "有职位的工资系数会变，但没有逐行确认，或者确认时看到的不是现在的数，没有保存";
            Ok((StatusCode::CONFLICT, json!({ "error": message, "code": "ORG_PAY_NOT_CONFIRMED", "payDifferences": differences }), None))
        }
        Err(OrgError::Sql(error)) => Err(error.into()),
    }
}

/// Nothing is said when every id was the member's own.
fn tell_renamed(answer: &mut Value, renamed: &[Renamed]) {
    if !renamed.is_empty() {
        answer["renamedMembers"] = json!(renamed);
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    members: Option<String>,
}

/// `GET /api/org/export` → `OrgExportDocument`; `?members=false` leaves the assignments out.
async fn export(State(state): State<Shared>, Query(query): Query<ExportQuery>) -> ApiResult<Response> {
    let members = match query.members.as_deref() {
        None | Some("true") => true,
        Some("false") => false,
        Some(_) => return Err(ApiError::bad_request("members 应是 true 或 false", "INVALID_ORG")),
    };
    Ok(json_response(StatusCode::OK, export_file(&state, members).await?))
}

/// One row for each member, as the page shows them: a file with two could not be brought in again.
pub(super) async fn export_file(state: &Shared, members: bool) -> ApiResult<Value> {
    let agents = agents(state).await?;
    let file = move |conn: &mut Connection| {
        Ok(transfer::export(&known::settled(&unreadable::load(conn, ENFORCEABLE)?.draft, &ids(&agents)), members))
    };
    state.db.call(file).await
}

/// A request that carries an export file as text: at worst every byte of it is escaped to two. The
/// rest is for the rows of `acceptPay`, one for every position and member at most.
const FILE_BODY_LIMIT: usize = 2 * model::EXPORT_BYTES + 256 * 1024;

/// `POST /api/org/check` (`OrgCheckRequest`) → `OrgCheckResponse`. Stores and sends nothing.
async fn check(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, FILE_BODY_LIMIT).await?;
    let (status, answer) = preview(&state, &bytes).await?;
    Ok(json_response(status, answer))
}

/// `POST /api/org/import` (`OrgImportRequest`) → `OrgSnapshot`, `ORG_UPDATED` after a real change.
async fn import(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, FILE_BODY_LIMIT).await?;
    let (status, answer, event) = bring_in(&state, &bytes, ENFORCEABLE).await?;
    if let Some(event) = event {
        state.hub.broadcast(&event);
    }
    Ok(json_response(status, answer))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckRequest {
    file: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportRequest {
    /// The one the check answered with: what the user saw is what is stored.
    revision: i64,
    file: String,
    /// The rows whose salary multiplier may change (`pay::Row`); every other one keeps its own.
    #[serde(default)]
    accept_pay: Vec<Value>,
}

/// The body as an object; serde alone would also take a list.
fn object<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Problem> {
    let object = bytes.trim_ascii_start().starts_with(b"{");
    parse_json(bytes, "导入参数无效", "INVALID_ORG").ok().filter(|_| object).ok_or_else(|| shape(""))
}

/// The first step of an import: what the file would change, and the findings afterwards.
pub(super) async fn preview(state: &Shared, bytes: &[u8]) -> ApiResult<(StatusCode, Value)> {
    let mut document = match object(bytes).and_then(|CheckRequest { file }| transfer::read(&file)) {
        Ok(document) => document,
        Err(problem) => return Ok(refused(vec![problem])),
    };
    let agents = agents(state).await?;
    let renamed = document.recognize(&ids(&agents));
    let found = state
        .db
        .call(move |conn| {
            let org = known::settled_org(unreadable::load(conn, ENFORCEABLE)?, &ids(&agents));
            let sessions = supervised(conn)?;
            Ok(document.draft(&org.draft).map(|draft| {
                let pay = pay::rows(&org.draft, &draft);
                json!({
                    "revision": org.revision,
                    "changes": pay::take_out(transfer::changes(&org.draft, &draft), &pay),
                    "pay": pay.into_iter().map(|change| change.json).collect::<Vec<_>>(),
                    "diagnostics": diagnose::diagnose(&draft, &agents, &sessions),
                })
            }))
        })
        .await?;
    let told = |mut answer| {
        tell_renamed(&mut answer, &renamed);
        (StatusCode::OK, answer)
    };
    Ok(found.map_or_else(refused, told))
}

/// The second step, after the user has seen the first: replaces the organization the check compared
/// with, and nothing newer. `enforced` is off afterwards, whatever it was (ruling Q8), and a salary
/// multiplier changes only in the rows the request accepts.
pub(super) async fn bring_in(state: &Shared, bytes: &[u8], enforceable: bool) -> ApiResult<(StatusCode, Value, Option<Value>)> {
    let read = |ImportRequest { revision, file, accept_pay }| -> Result<_, Problem> {
        let document = transfer::read(&file)?;
        Ok((revision, document, transfer::list::<pay::Row>(Some(accept_pay.into()), "acceptPay")?))
    };
    let (revision, mut document, accepted) = match object(bytes).and_then(read) {
        Ok(read) => read,
        Err(problem) => return Ok(invalid(vec![problem])),
    };
    let (agents, tools) = roster(state).await?;
    let renamed = document.recognize(&ids(&agents));
    let outcome = state
        .db
        .call(move |conn| {
            let sessions = supervised(conn)?;
            // `Document::draft` leaves `enforced` off, so there is nothing to allow.
            let name = |id: &str| tools.get(id).cloned().unwrap_or_else(|| id.into());
            let next = |old: &Draft| {
                let old = &known::settled(old, &ids(&agents));
                document.draft(old).and_then(|file| pay::settle(old, file, &accepted, &name)).map_err(OrgError::Invalid)
            };
            let done = store::replace_with(conn, revision, next);
            Ok(unreadable::explained(conn, enforceable, done)?
                .map(|(org, changed)| (told_with(conn, snapshot(&org, &agents, &sessions, enforceable)), changed)))
        })
        .await?;
    answer(outcome, renamed)
}

/// 400 `INVALID_ORG` of a request that has no event.
fn refused(problems: Vec<Problem>) -> (StatusCode, Value) {
    let (status, answer, _) = invalid(problems);
    (status, answer)
}

/// 400 `INVALID_ORG` with every fault in `problems`, `path` being the first one's (`""` for the request
/// as a whole) and `error` all of them in one text. Of more than `model::LISTED` it says how many are left out.
fn invalid(mut problems: Vec<Problem>) -> (StatusCode, Value, Option<Value>) {
    let more = problems.len().saturating_sub(model::LISTED);
    if more > 0 {
        problems.truncate(model::LISTED);
        problems.push(Problem::new("", format!("另外还有 {more} 处没有列出来，改好上面这些再试")));
    }
    let error = problems.iter().map(|p| p.message.as_str()).collect::<Vec<_>>().join("；");
    let list: Vec<Value> = problems
        .iter()
        .map(|p| {
            let mut one = json!({ "path": p.path, "message": p.message });
            if !p.members.is_empty() {
                one["members"] = p.members.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
            }
            one
        })
        .collect();
    (StatusCode::BAD_REQUEST, json!({ "error": error, "code": "INVALID_ORG", "path": problems[0].path, "problems": list }), None)
}

/// One acknowledged finding in `PutOrgRequest.acknowledge`. A legacy client that sends only a
/// code (or omits `digest`) has `digest: None` and is treated as unacknowledged (409).
struct Acknowledge {
    code: String,
    digest: Option<String>,
}

struct Request {
    revision: i64,
    /// Findings the user has seen and accepts (each with code + digest).
    acknowledge: Vec<Acknowledge>,
    /// The stored positions whose salary multiplier the user agreed to change.
    pay_changes: Vec<pay::Confirmation>,
    draft: Draft,
}

fn shape(path: &str) -> Problem {
    Problem::new(path, "内容不完整、类型不对，或有不认识的项")
}

fn part<T: DeserializeOwned>(value: Option<Value>, path: &str) -> Result<T, Problem> {
    value.and_then(|value| serde_json::from_value(value).ok()).ok_or_else(|| shape(path))
}

fn list<T: DeserializeOwned>(value: Option<Value>, path: &str) -> Result<Vec<T>, Problem> {
    let items: Vec<Value> = part(value, path)?;
    items.into_iter().enumerate().map(|(i, item)| part(Some(item), &format!("{path}[{i}]"))).collect()
}

fn parse_acknowledge(value: Value, path: &str) -> Result<Acknowledge, Problem> {
    match value {
        Value::String(code) => Ok(Acknowledge { code, digest: None }),
        Value::Object(mut fields) => {
            let code: String = part(fields.remove("code"), path)?;
            let digest = match fields.remove("digest") {
                None => None,
                Some(raw) => {
                    let text: String = part(Some(raw), path)?;
                    (!text.is_empty()).then_some(text)
                }
            };
            if fields.is_empty() { Ok(Acknowledge { code, digest }) } else { Err(shape(path)) }
        }
        _ => Err(shape(path)),
    }
}

/// `PutOrgRequest`, taken apart so that a refusal names the part that is wrong. Nothing in it is
/// optional but `acknowledge` and `payChanges`, and nothing else may be in it.
fn parse(request: Value) -> Result<Request, Problem> {
    let mut fields: Map<String, Value> = part(Some(request), "")?;
    let mut take = |name: &str| fields.remove(name);
    let revision = part(take("revision"), "revision")?;
    let acknowledge = match take("acknowledge") {
        None => Vec::new(),
        Some(raw) => {
            let items: Vec<Value> = part(Some(raw), "acknowledge")?;
            items
                .into_iter()
                .enumerate()
                .map(|(i, item)| parse_acknowledge(item, &format!("acknowledge[{i}]")))
                .collect::<Result<_, _>>()?
        }
    };
    if let Some(i) = acknowledge.iter().position(|item| !diagnose::SEVERITY.iter().any(|(known, _)| *known == item.code)) {
        return Err(Problem::new(format!("acknowledge[{i}]"), "没有这项体检"));
    }
    let pay_changes = match take("payChanges") {
        None => Vec::new(),
        Some(rows) => list::<pay::Confirmation>(Some(rows), "payChanges")?,
    };
    let twice = |i: &usize| pay_changes[..*i].iter().any(|row| row.position_id == pay_changes[*i].position_id);
    if let Some(i) = (0..pay_changes.len()).find(twice) {
        return Err(Problem::new(format!("payChanges[{i}]"), "同一个职位的工资系数写了两遍"));
    }
    let draft = Draft {
        enforced: part(take("enforced"), "enforced")?,
        rules: part(take("rules"), "rules")?,
        positions: list(take("positions"), "positions")?,
        departments: list(take("departments"), "departments")?,
        members: list(take("members"), "members")?,
    };
    if fields.is_empty() { Ok(Request { revision, acknowledge, pay_changes, draft }) } else { Err(shape("")) }
}

/// Ruling Q4: `enforced` goes on only by itself (so no template or import brings it along), only
/// when something applies it, and only after the user accepted every error-level finding by code
/// and digest. While it is on, a change (a template, say) needs the same for the error-level
/// findings it adds.
fn may_enforce(
    old: &Draft,
    new: &Draft,
    acknowledge: &[Acknowledge],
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
    let accepted = |d: &Value| {
        let (Some(code), Some(digest)) = (d["code"].as_str(), d["digest"].as_str().filter(|s| !s.is_empty())) else {
            return false;
        };
        acknowledge.iter().any(|item| item.code == code && item.digest.as_deref() == Some(digest))
    };
    if old.enforced {
        let (before, diagnostics) = (diagnostics(old), diagnostics(new));
        let added: Vec<Value> = diagnostics.iter().filter(|d| !is_known(d, &before)).cloned().collect();
        if added.iter().filter(|d| d["severity"] == "error").all(accepted) {
            return Ok(());
        }
        return Err(OrgError::NotReady { message: "这样改会带来还没确认的严重问题，没有保存", diagnostics });
    }
    if contents(old) != contents(new) {
        let message = "先保存其他改动，再单独让职位限制生效；套用模板或导入不会顺带打开它";
        return Err(OrgError::Invalid(vec![Problem::new("enforced", message)]));
    }
    let diagnostics = diagnostics(new);
    if diagnostics.iter().filter(|d| d["severity"] == "error").all(accepted) {
        return Ok(());
    }
    Err(OrgError::NotReady { message: "体检还有没确认的问题", diagnostics })
}

/// Whether `finding` was there `before`, about the same members and sessions or more.
fn is_known(finding: &Value, before: &[Value]) -> bool {
    let list = |d: &Value, key: &str| d[key].as_array().cloned().unwrap_or_default();
    before.iter().any(|old| {
        old["code"] == finding["code"]
            && list(finding, "agentIds").iter().all(|id| list(old, "agentIds").contains(id))
            && list(finding, "sessionIds").iter().all(|id| list(old, "sessionIds").contains(id))
    })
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
    Ok(roster(state).await?.0)
}

fn ids(agents: &[Agent]) -> Vec<&str> {
    agents.iter().map(|a| a.id.as_str()).collect()
}

/// `agents`, and what the tool of each is called.
async fn roster(state: &Shared) -> ApiResult<(Vec<Agent>, HashMap<String, String>)> {
    let policy = state.db.call(|conn| crate::orchestrator::store::read_policy(conn)).await?;
    let cli_review = policy["cliReviewByWorkspace"].as_object().is_some_and(|projects| projects.values().any(|on| *on == true));
    let (mut agents, mut tools) = (Vec::new(), HashMap::new());
    for agent in state.agents(None).await? {
        if let (Some(id), Some(name)) = (agent["id"].as_str(), agent["displayName"].as_str().filter(|name| !name.is_empty())) {
            tools.insert(id.into(), name.into());
        }
        agents.push(Agent {
            id: agent["id"].as_str().unwrap_or_default().to_string(),
            installed: agent["installed"] == true,
            workspace: agent["kind"] == "cli",
            can_run_review: batch_review::pick_reviewer(state, Some(&agent), cli_review).await.is_some(),
        });
    }
    Ok((agents, tools))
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
