//! Approval of a plan card (`approvePlan`, `persistPlanMessage` of ops-approval.ts): the card and
//! the run record are written in one transaction, then the run is dispatched.

use serde_json::{Map, Value, json};

use super::complexity::Level;
use super::dispatch::{DispatchOptions, dispatch};
use super::graph::{self, GraphOptions};
use super::lineup;
use super::managed::{approval_facts, emit, not_checked, not_startable};
use super::planned_by;
use super::runs;
use super::shown::{self, Chosen, Yes};
use super::stopping::{self, Asked};
use super::take_back;
use crate::error::ApiError;
use crate::local::work::{self, Hold};
use crate::org::effective::Way;
use crate::org::supervise::{self, Needed, start_facts};
use crate::repo;
use crate::server::Shared;
use crate::worktree::{Answers, NoStart, Place, can_look};

/// Why an approval was not taken. With a `code` the user agreed to something else than what holds now, or to what
/// positions do not allow (`shown.rs`), and has to be asked again, or the organization let no run begin; the card still waits.
#[derive(Debug)]
pub struct Refusal {
    pub message: String,
    pub code: Option<&'static str>,
    /// The error it was, with whatever else that says; for the answer to the client.
    error: Option<ApiError>,
}

impl Refusal {
    /// As the answer to the click.
    pub fn answer(self) -> ApiError {
        match (self.code, self.error) {
            (Some(_), Some(error)) => error,
            _ => ApiError::not_found(self.message, None),
        }
    }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Refusal { message, code: None, error: None }
    }
}

impl From<&str> for Refusal {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<ApiError> for Refusal {
    fn from(error: ApiError) -> Self {
        let code = error.code.filter(|_| shown::is_refusal(&error) || supervise::is_refusal(&error));
        Refusal { message: error.message.clone(), code, error: Some(error) }
    }
}

/// `approvePlan`: marks the card approved, records the run and dispatches it. `req["shown"]` is the digest
/// the card came with; it is compared before anything is begun, and again in the transaction that approves.
/// `caller` explicitly declares whether a synchronous caller waits for the answer or a background task runs it.
pub async fn approve_as(state: &Shared, session_id: &str, req: &Value, caller: stopping::Caller) -> Result<(), Refusal> {
    stopping::on_behalf(Asked::now(state, session_id), carry_out(state, session_id, req, caller)).await
}

/// Test-only shorthand for synchronous button approval (`Caller::Sync`). Production entries must call
/// [`approve_as`] with an explicit [`stopping::Caller`].
#[cfg(test)]
pub async fn approve(state: &Shared, session_id: &str, req: &Value) -> Result<(), Refusal> {
    approve_as(state, session_id, req, stopping::Caller::Sync).await
}

async fn carry_out(state: &Shared, session_id: &str, req: &Value, caller: stopping::Caller) -> Result<(), Refusal> {
    let mut asked_for = None;
    if let Err(why) = approve_card(state, session_id, req, caller, &mut asked_for).await {
        match asked_for {
            // Refused, and meanwhile another click on the same card was not: what the user wanted is under way.
            Some(card) if approved_meanwhile(state, &card).await.unwrap_or(false) => {}
            _ => return Err(why),
        }
    }
    // Stored is not begun: the click is answered when it is known which of the two it came to.
    Ok(take_back::came_to(state, session_id, req["planId"].as_str().unwrap_or_default()).await?)
}

/// `asked_for`: the card, as long as this approval has not been recorded.
async fn approve_card(
    state: &Shared,
    session_id: &str,
    req: &Value,
    caller: stopping::Caller,
    asked_for: &mut Option<Value>,
) -> Result<(), Refusal> {
    let plan_id = req["planId"].as_str().unwrap_or_default().to_string();
    let message_id = req["messageId"].as_str().map(str::to_string);
    // When another click before this one came to nothing, the card tells so, and this one was not given to that (`shown`).
    let run_id = format!("run_{plan_id}");
    let turn = take_back::alone(state, &run_id).await;
    let (sid, pid, mid) = (session_id.to_string(), plan_id.clone(), message_id.clone());
    let (card, session, origin) = state
        .db
        .call(move |conn| {
            let session = repo::get_session(conn, &sid)?.ok_or_else(|| ApiError::not_found(format!("Session not found: {sid}"), None))?;
            let card = super::store::plan_card(conn, &sid, &pid, mid.as_deref())?;
            Ok((card.clone(), session, super::plans::plan_origin(conn, &card)))
        })
        .await
        .map_err(|e| e.message)?;
    let plan = card["planPayload"].clone();
    // Not a plan: a due sentence that waits for the user's click.
    if super::store::is_held_turn(&card) {
        return super::unattended::start(state, session_id, &card, req).await;
    }
    let workspace = session["workspacePath"].as_str().unwrap_or_default().to_string();
    // This approval lets the results into the user's own files: it must say which version they saw.
    if req.get("revisionCount").is_none_or(Value::is_null) && work::needs_card(state, &workspace).await {
        return Err("这个项目的成果会写回你的文件夹，但这次批准没有说明批准的是哪一版方案，没有派工。请刷新后在方案卡片上重新批准。".into());
    }
    if req.get("revisionCount").is_some_and(|r| !r.is_null()) && req["revisionCount"] != plan["revisionCount"] {
        return Err("方案版本已变化，请刷新后重试。".into());
    }
    if plan["status"] == "APPROVED" {
        return Ok(()); // `came_to` says what became of it
    }
    if plan["status"] != "PENDING" {
        return Err("此方案已取消或已被修订，不能执行。".into());
    }
    if plan["proposedTasks"].as_array().is_none_or(Vec::is_empty) {
        return Err("方案没有可执行任务，请在受阻卡片上点击“重新规划”。".into());
    }
    let sent = req["shown"].as_str().map(str::to_string);
    let disk = shown::disk(state, &workspace).await?;
    let same_card = message_id.as_deref() == card["id"].as_str() && req["revisionCount"] == plan["revisionCount"];
    let (st, session_now, card_now) = (state.clone(), session.clone(), card.clone());
    let tasks = choice(state, session_id, &plan, req, same_card).await.ok().map(Choice::chosen);
    let yes = Yes { sent: sent.clone(), picked: shown::picked(req), disk, tasks };
    state.db.call(move |conn| shown::check_plan(&st, conn, &session_now, &card_now, &yes)).await?;
    // Asked again where the record is written; here before anything is waited for.
    if planned_by::is_of_another(&session, &card) {
        let (st, author) = (state.clone(), card["senderId"].as_str().unwrap_or_default().to_string());
        let why = state.db.call(move |conn| Ok(planned_by::another(&st, conn, &session, &author))).await?;
        return Err(planned_by::refusal(&why.unwrap_or_default()).into());
    }
    let (goal, attachments, _) = origin.map_err(|e| e.message)?;
    crate::git_version::need(&state.data_dir).await?;
    // A local folder project (never a Git one) is held from here until its run is dispatched.
    let hold = match work::hold(state, &workspace).await {
        Ok(hold) => hold,
        Err(why) => {
            super::plans::tell_stopped_removal(state, session_id, &workspace, &why).await;
            return Err(why.into());
        }
    };
    if hold.is_some() && approved_meanwhile(state, &card).await? {
        return Ok(());
    }
    let folder = workspace.clone();
    let workspace = hold.as_ref().map_or(workspace, Hold::git_folder);
    if let Some(previous) = plan["previousStageSha"].as_str() {
        let continues = if let Some(hold) = &hold {
            hold.continues(state, previous).await?
        } else {
            let folder = std::path::Path::new(&workspace);
            match can_look(folder) {
                Err(NoStart::Unread) => {
                    *asked_for = Some(card);
                    return Err(not_startable(NoStart::Unread).into());
                }
                // A folder that is gone is not where the stage before it left the project.
                _ if !folder.is_dir() => false,
                _ => match Answers::within(std::time::Duration::from_secs(5)).place(folder).await {
                    Ok(Place::Detached { sha } | Place::Branch { sha, .. }) => sha == previous,
                    Ok(Place::Nowhere | Place::Unborn | Place::Adrift) => false,
                    Err(silent) => {
                        *asked_for = Some(card);
                        return Err(not_checked(&silent).into());
                    }
                },
            }
        };
        if !continues {
            return Err("工作区与上阶段交付提交不一致，请重新规划。".into());
        }
    }
    let Choice { tasks: final_tasks, locked, ways, team, decisions } = choice(state, session_id, &plan, req, same_card).await?;
    if plan[take_back::NOT_BEGUN].is_object() && !super::late::is_free(state, &run_id, session_id).await {
        return Err(
            "上一次批准留下的记录还没有存好，多半是数据库正被别的程序占着，所以这次没有开始。方案还在，请稍后在方案卡片上再点批准。".into(),
        );
    }
    let mut next = plan.clone();
    if let Some(next) = next.as_object_mut() {
        next.shift_remove(take_back::NOT_BEGUN);
    }
    next["runId"] = json!(run_id);
    next["originalGoal"] = json!(goal);
    next["attachmentIds"] = json!(attachments.iter().map(|a| a["id"].clone()).collect::<Vec<_>>());
    next["status"] = json!("APPROVED");
    if let Some(team) = &team {
        next["team"] = team.clone();
    }
    if let Some(d) = &decisions {
        next["dispatchDecisions"] = json!(d);
    }
    next["proposedTasks"] = json!(final_tasks);
    let approval = match &hold {
        None => match approval_facts(&workspace).await {
            Ok(facts) => facts,
            Err(why) => {
                *asked_for = Some(card);
                return Err(why.into());
            }
        },
        Some(hold) => {
            let synced = hold.sync(state).await;
            super::plans::tell_set_aside(state, session_id, hold.set_aside()).await;
            let mut facts = synced?;
            // This function runs for the user's own approval only; a plan that starts without one goes
            // through `plans.rs` and never gets this mark. `batch_review` writes back only with it.
            facts.insert("userApproved".into(), json!(true));
            // The stage starts from what was delivered plus the user's own edits since; a recovery
            // compares this with the run's baseline.
            if next["previousStageSha"].is_string() {
                next["previousStageSha"] = facts["originalSha"].clone();
            }
            facts
        }
    };
    let tasks = Some(Chosen { tasks: final_tasks.clone(), locked: locked.clone(), ways: ways.clone() });
    // The hold may have waited for long: what the user agreed to has to be so at this moment.
    let yes = Yes { sent, picked: shown::picked(req), disk: shown::disk(state, &folder).await?, tasks };
    // The card stays, to be approved again. When nobody waits for the answer, the card and the conversation say so.
    let notice = stopping::notice_of_approval(&run_id);
    if stopping::overtaken(state) {
        if caller == stopping::Caller::Background {
            let mark = take_back::to_mark(&card, stopping::NOT_STARTED, &approval);
            stopping::tell_card_not_started(state, session_id, notice, mark).await;
        }
        return Err(stopping::NOT_STARTED.into());
    }
    let start = Start { locked: locked.clone(), approval, ways };
    let updated = record_approval(state, session_id, &card, next, start, yes).await?;
    let Some(updated) = updated else { return Ok(()) };
    #[cfg(test)]
    take_back::reach(state, super::wrap_up::At::Approved).await;
    emit(state, "MESSAGE_UPDATED", "message", updated);
    let opts = DispatchOptions {
        run_id: run_id.clone(),
        attachments,
        locked,
        allow_auto_publish: true,
        level: lineup::asked_by(&plan),
        recovery: None,
        disable_prerequisites: false,
        hold,
        way: None, // in the record already, task by task
        unasked: false,
        turn: Some(turn.clone()),
        caller,
        notice: Some(notice),
    };
    match dispatch(state, session_id, &final_tasks, &goal, opts).await {
        // The card went back with what the conversation was told, or will as soon as the database lets it.
        Err(why) if caller == stopping::Caller::Background && why == stopping::NOT_STARTED => Err(why.into()),
        Err(why) => Err(take_back::take_back(state, &turn, &folder, &why).await.into()),
        begun => Ok(begun?),
    }
}

/// What the user chose on a plan card, made into the tasks a run starts with.
pub struct Choice {
    pub tasks: Vec<Value>,
    /// Who the user named for which task.
    pub locked: Map<String, Value>,
    ways: Vec<(String, Way)>,
    team: Option<Value>,
    decisions: Option<Vec<Value>>,
}

impl Choice {
    pub fn chosen(self) -> Chosen {
        Chosen { tasks: self.tasks, locked: self.locked, ways: self.ways }
    }
}

/// `req`: an approval, or the question of a card about itself, which names a choice alike. `same_card`: it
/// says which card and which version it is for.
pub async fn choice(state: &Shared, session_id: &str, plan: &Value, req: &Value, same_card: bool) -> Result<Choice, String> {
    let plan_id = plan["planId"].as_str().unwrap_or_default();
    let strict = plan["graphVersion"] == 1;
    let original = graph::validate(plan["proposedTasks"].as_array().unwrap_or(&vec![]), GraphOptions { strict, full_plan: false })?;
    if req.get("dispatchSelection").is_some_and(|v| !v.is_null()) && (req.get("editedTasks").is_some_and(|v| !v.is_null()) || !same_card) {
        return Err("请对当前方案单独确认派工选择。".into());
    }
    if req.get("teamChoice").is_some_and(|v| !v.is_null())
        && (req.get("dispatchSelection").is_some_and(|v| !v.is_null())
            || req.get("editedTasks").is_some_and(|v| !v.is_null())
            || !same_card)
    {
        return Err("请对当前方案单独确认团队模板，不可混用改派或编辑任务。".into());
    }
    let team = match req.get("teamChoice").filter(|v| !v.is_null()) {
        Some(choice) => Some(super::teams::confirm(&super::teams::context(state, session_id, plan_id).await?, choice)?),
        None => None,
    };
    let decisions = match req.get("dispatchSelection").filter(|v| !v.is_null()) {
        Some(selection) => Some(super::teams::resolve(&super::teams::preview(state, session_id, plan_id).await?, selection)?),
        None => None,
    };
    let mut selected: Vec<(String, String)> =
        decisions.iter().flatten().filter_map(|d| Some((d["taskId"].as_str()?.to_string(), d["member"].as_str()?.to_string()))).collect();
    for row in team.as_ref().and_then(|t| t["assignments"].as_array()).into_iter().flatten() {
        let (t, m) = (row["taskId"].as_str().unwrap_or_default().to_string(), row["member"].as_str().unwrap_or_default().to_string());
        selected.retain(|(x, _)| *x != t);
        selected.push((t, m));
    }
    let pick = |id: &str| selected.iter().find(|(t, _)| t == id).map(|(_, m)| m.clone());
    let final_tasks: Vec<Value> = match req.get("editedTasks").and_then(Value::as_array) {
        Some(edited) => graph::validate(edited, GraphOptions { strict, full_plan: false })?,
        None => original
            .iter()
            .map(|t| match pick(t["id"].as_str().unwrap_or_default()) {
                Some(m) => {
                    let mut t = t.clone();
                    t["agentId"] = json!(m);
                    t["agentName"] = json!(m);
                    t
                }
                None => t.clone(),
            })
            .collect(),
    };
    if plan["remainingStages"].as_array().is_some_and(|s| !s.is_empty())
        && original.iter().any(|t| !final_tasks.iter().any(|f| f["id"] == t["id"]))
    {
        return Err("后续阶段依赖本阶段交付，删除任务前请重新规划。".into());
    }
    let mut locked = Map::new();
    let mut ways = Vec::new();
    for t in &final_tasks {
        let id = t["id"].as_str().unwrap_or_default();
        let mut way = Way::Auto;
        if pick(id).is_some() {
            locked.insert(id.into(), t["agentId"].clone());
            way = if team.is_some() { Way::Named } else { Way::Advice };
        } else if req.get("editedTasks").is_some_and(|v| !v.is_null())
            && let Some(prev) = original.iter().find(|o| o["id"] == id)
            && prev["agentId"] != t["agentId"]
        {
            locked.insert(id.into(), t["agentId"].clone());
            way = Way::Named;
        }
        ways.push((id.to_string(), way));
    }
    Ok(Choice { tasks: final_tasks, locked, ways, team, decisions })
}

/// Whether the card was approved while this approval waited for the project.
async fn approved_meanwhile(state: &Shared, card: &Value) -> Result<bool, String> {
    let id = card["id"].as_str().unwrap_or_default().to_string();
    let current = state.db.call(move |conn| repo::get_message(conn, &id)).await.map_err(|e| e.message)?;
    Ok(current.is_some_and(|c| c["planPayload"]["status"] == "APPROVED"))
}

/// What the run of an approved plan starts with, beside the plan.
#[derive(Default)]
pub struct Start {
    /// Who the user named for which task.
    pub locked: Map<String, Value>,
    /// The commit and the folder it was approved on (`approval_workspace`, or the held local folder).
    pub approval: Map<String, Value>,
    /// How each task came to its member.
    pub ways: Vec<(String, Way)>,
}

/// `persistPlanMessage` with an approval: card and run record in one transaction. `None` when
/// the card was approved meanwhile.
pub async fn record_approval(
    state: &Shared,
    session_id: &str,
    card: &Value,
    plan: Value,
    start: Start,
    yes: Yes,
) -> Result<Option<Value>, Refusal> {
    let (sid, card_id) = (session_id.to_string(), card["id"].as_str().unwrap_or_default().to_string());
    let (st, Start { locked, approval, ways }) = (state.clone(), start);
    let supervisor = card["senderId"].as_str().unwrap_or_default().to_string();
    state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let session = repo::get_session(&tx, &sid)?.ok_or_else(|| ApiError::conflict("方案所属会话不存在", None))?;
            let current = repo::get_message(&tx, &card_id)?;
            let Some(current) = current.filter(|c| {
                c["sessionId"] == sid.as_str()
                    && c["type"] == "PLAN_APPROVAL_CARD"
                    && c["planPayload"]["planId"] == plan["planId"]
                    && c["planPayload"]["revisionCount"] == plan["revisionCount"]
            }) else {
                return Err(ApiError::conflict("方案版本已变化，请刷新后重试。", None));
            };
            if current["planPayload"]["status"] == "APPROVED" {
                return Ok(None);
            }
            if current["planPayload"]["status"] != "PENDING" {
                return Err(ApiError::conflict("此方案已取消或已被修订，不能执行。", None));
            }
            // The record is for who wrote the plan: they have to lead at this moment, however long this waited.
            if let Some(why) = planned_by::another(&st, &tx, &session, &supervisor) {
                return Err(ApiError::conflict(planned_by::refusal(&why), None));
            }
            let routes = shown::check_plan(&st, &tx, &session, &current, &yes)?;
            let message = super::store::update_message(
                &tx,
                &card_id,
                super::store::MessagePatch { plan_payload: Some(plan.clone()), ..Default::default() },
            )?
            .ok_or_else(|| ApiError::conflict("保存方案失败", None))?;
            let run_id = plan["runId"].as_str().unwrap_or_default();
            let earlier = runs::get_run(&tx, run_id)?;
            if run_id.is_empty() || earlier.as_ref().is_some_and(|run| run[take_back::NOT_BEGUN] != true) {
                return Err(ApiError::conflict("方案运行标识缺失或已占用", None));
            }
            if let Some(never) = &earlier {
                take_back::make_room(&tx, run_id, never)?;
            }
            let mut record = run_record(&session, &supervisor, &plan, &locked, approval, super::store::read_policy(&tx)?);
            let mut before = current["planPayload"].clone();
            if let Some(before) = before.as_object_mut() {
                before.shift_remove(take_back::NOT_BEGUN);
            }
            record[take_back::CARD_BEFORE] = before;
            let tasks = plan["proposedTasks"].as_array().map_or(&[][..], Vec::as_slice);
            let leads = session["supervisorAgentId"].as_str().unwrap_or("claude");
            let (facts, routes) = start_facts(&st, &tx, &ways, Needed { supervisor: leads, locked: &locked, tasks, routes })?;
            for (key, value) in facts {
                record[key] = value;
            }
            // Whatever starts a task of this run later chooses from these.
            record["routes"] = routes;
            record["thinking"] = json!(lineup::asked_by(&plan).map(Level::as_str));
            runs::save_run(&tx, run_id, &record)?;
            tx.commit()?;
            Ok(Some(message))
        })
        .await
        .map_err(Refusal::from)
}

/// The user's yes to the card as it stands now, for the tests of everything that comes after it.
#[cfg(test)]
pub async fn as_shown(state: &Shared, session_id: &str, req: &Value) -> Result<(), String> {
    let mut req = req.clone();
    if let Ok(card) = shown::plan_card(state, session_id, req["planId"].as_str().unwrap_or_default(), req["messageId"].as_str(), &req).await
    {
        req["shown"] = card["digest"].clone();
    }
    approve_as(state, session_id, &req, stopping::Caller::Sync).await.map_err(|refused| refused.message)
}

/// The run record an approval writes with its card (`persistPlanMessage`).
pub fn run_record(
    session: &Value,
    supervisor: &str,
    plan: &Value,
    locked: &Map<String, Value>,
    approval: Map<String, Value>,
    policy: Value,
) -> Value {
    let sid = session["id"].clone();
    let workspace_key = session["workspacePath"].clone();
    let calls: Vec<Value> = if plan["planningInfo"]["stage"] == 1 {
        plan["planningInfo"]["attempts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a.get("usage").filter(|u| !u.is_null()).cloned())
            .collect()
    } else {
        vec![]
    };
    let mut s = Map::new();
    s.insert("sessionId".into(), sid);
    s.insert("phase".into(), json!("PREPARING"));
    s.insert("threadIds".into(), json!([]));
    s.insert("schemaVersion".into(), json!(1));
    s.insert("supervisorId".into(), json!(supervisor));
    s.insert("allowAutoPublish".into(), json!(true));
    s.insert("workspaceKey".into(), workspace_key);
    for (k, v) in approval {
        s.insert(k, v);
    }
    s.insert("planId".into(), plan["planId"].clone());
    s.insert("revisionCount".into(), plan["revisionCount"].clone());
    if !plan["originMessageId"].is_null() {
        s.insert("originMessageId".into(), plan["originMessageId"].clone());
    }
    s.insert("goal".into(), plan.get("originalGoal").filter(|g| !g.is_null()).unwrap_or(&plan["planMarkdown"]).clone());
    s.insert("attachmentIds".into(), plan.get("attachmentIds").filter(|g| !g.is_null()).cloned().unwrap_or(json!([])));
    if !plan["disablePrerequisites"].is_null() {
        s.insert("disablePrerequisites".into(), plan["disablePrerequisites"].clone());
    }
    s.insert("tasks".into(), plan["proposedTasks"].clone());
    s.insert("calls".into(), json!(calls));
    for key in ["team", "dispatchDecisions"] {
        if !plan[key].is_null() {
            s.insert(key.into(), plan[key].clone());
        }
    }
    s.insert("lockedAgentIds".into(), Value::Object(locked.clone()));
    s.insert("policy".into(), policy);
    Value::Object(s)
}
