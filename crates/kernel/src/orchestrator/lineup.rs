//! Who may do a task, and with which model: the list the card shows, first choice first and then who
//! takes over, by the rules of `routing.rs`. One function makes it for the card, for the approval, for the
//! dispatch and for the recovery list.
//!
//! A run keeps the lists its user agreed to (`routes` of its record). Whatever starts a task takes the first
//! member of its list who can work now, and nobody who is not on it: when nobody on the list is left, the
//! task waits for the user to agree to another one.
//!
//! Which model that is gets decided here too, once, with everything that has a say in it: routing by cost,
//! the member's own setting, the thinking level, the defaults. Nothing decides about it after that: whatever
//! starts a member takes a [`Pinned`], which only [`allowed`] makes.
//!
//! What positions keep a member from is decided here for all of them ([`Positions`]): a member they refuse a
//! task is on no list of it. Nobody steps in for such a member unasked, the supervisor neither.

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::complexity::{self, Level};
use super::managed::{MAX_ATTEMPTS, needs_workspace, role_matches};
use super::planner::find_agent;
use super::{api_model, position_limits, routing, runs};
use crate::error::{ApiError, ApiResult};
use crate::logging;
use crate::org::effective::{Applied, Code, Refusal, Way, tasks_taken};
use crate::org::supervise::NO_WORKERS_CODE;
use crate::repo;
use crate::server::AppState;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

const OWN_DEFAULT: &str = "它自己的默认模型";
/// Stages of routing by cost that chose this very model: the thinking level leaves it alone.
const LOCKED_STAGES: [&str; 3] = ["worker-free", "worker-cheap", "worker-fallback"];
/// What a service is asked for that has no model set anywhere.
const SERVICE_DEFAULT: &str = "gpt-4o";

/// One place on a list: what is shown of it and kept (`shown`), and the route a worker is started with.
#[derive(Debug, Clone)]
pub struct Entry {
    pub shown: Value,
    pub route: Value,
}

/// Who does a task and with which model: a place the user agreed to that holds now too.
#[derive(Debug, Clone)]
pub struct Pinned {
    shown: Value,
    route: Value,
}

impl Pinned {
    pub fn agent(&self) -> &str {
        s(&self.shown, "agentId")
    }

    pub fn kind(&self) -> &str {
        s(&self.shown, "targetKind")
    }

    pub fn provider(&self) -> Option<&str> {
        self.shown["providerId"].as_str()
    }

    /// The model the member is told, as the card named it. `None`: the card said that it uses its own default.
    pub fn model(&self) -> Option<&str> {
        self.shown["modelId"].as_str()
    }

    /// The model it is named with where the user reads it.
    pub fn told(&self) -> &str {
        self.model().unwrap_or(OWN_DEFAULT)
    }

    /// The model the thinking level put this one in the place of.
    pub fn instead_of(&self) -> Option<&str> {
        self.shown["insteadOf"].as_str()
    }

    /// For the records of what was used only: with its own default, the model the member said it has.
    pub fn reckoned(&self) -> Option<&str> {
        self.route["modelId"].as_str().filter(|m| !m.is_empty())
    }

    pub fn stage(&self) -> Option<&str> {
        self.route["stage"].as_str()
    }

    #[cfg(test)]
    pub fn for_test(shown: Value) -> Pinned {
        Pinned { route: shown.clone(), shown }
    }
}

/// Of what the user agreed to for a task, in their order, what holds `now`.
pub fn allowed(agreed: &[Value], now: &[Entry]) -> Vec<Pinned> {
    let holds = |a: &Value| now.iter().find(|n| same(a, &n.shown)).map(|n| Pinned { shown: a.clone(), route: n.route.clone() });
    agreed.iter().filter_map(holds).collect()
}

/// The thinking level asked for all tasks of the plan on a card; `None`: each task has its own.
pub fn asked_by(plan: &Value) -> Option<Level> {
    let level = plan["thinkingLevel"].as_str().and_then(Level::parse);
    level.filter(|_| plan["thinkingMode"].as_str().is_some_and(|m| m != "auto"))
}

/// The one a run was agreed to with (`thinking` of its record).
pub fn asked_of(run: &Value) -> Option<Level> {
    run["thinking"].as_str().and_then(Level::parse)
}

/// The thinking level `task` is done with.
pub fn level(task: &Value, asked: Option<Level>) -> Level {
    asked.unwrap_or_else(|| {
        let text = format!("{}\n{}", s(task, "title"), s(task, "executionSpec"));
        let files = task["targetFiles"].as_array().map_or(0, Vec::len);
        complexity::assess(&complexity::Input { text: &text, target_files_count: files, mode: Some("auto"), ..Default::default() }).level
    })
}

/// The members, the model services and the rules a list is made from.
#[derive(Debug, Clone, Default)]
pub struct Crew {
    pub supervisor: String,
    pub agents: Vec<Value>,
    pub providers: Vec<Value>,
    pub policy: Value,
    /// The thinking level asked for all tasks; `None`: each has its own.
    pub asked: Option<Level>,
    /// Whom positions let take what.
    pub positions: Positions,
}

/// What positions say about the tasks of a plan or of a run. While nothing is enforced (the default) they say
/// nothing, and every list is what it was without them.
#[derive(Debug, Clone, Default)]
pub struct Positions {
    org: Applied,
    /// They are enforced, or that cannot be read, and what they allow is not known: nobody may take anything. Why, and
    /// the code of that.
    unread: Option<(String, Option<&'static str>)>,
    /// How each task comes to its member, where no run has it on record yet.
    ways: Vec<(String, Way)>,
    /// What the members of the run have worked on (P12, P13).
    attempts: Vec<Value>,
    /// How often each task of the run may be tried whatever the position of who does it, as far as that is known.
    tries: Vec<(String, i64)>,
}

const UNREAD: &str = "读不到组织架构里的职位限制，不知道谁能接这些任务。请到“设置 → 团队 → 组织架构”里检查，或稍后再试。";

/// Why nobody knows what positions allow. A record that cannot be read says so itself; anything else is a failure of
/// the database.
pub(super) fn told_unread(error: &ApiError) -> String {
    if error.status == axum::http::StatusCode::CONFLICT { error.message.clone() } else { UNREAD.into() }
}

impl Positions {
    /// As they are now, for what has no run yet: a card, its approval, a run that is about to begin.
    pub fn now(conn: &Connection, ways: &[(String, Way)]) -> Positions {
        match Applied::now(conn) {
            Ok(org) => Positions { org, ways: ways.to_vec(), ..Positions::default() },
            Err(e) => Positions::unread(&e),
        }
    }

    /// For the tasks of a run: as they are now and as they were when it began (`Applied::for_run`). `attempts`: of the
    /// run, as far as they are known here; the record may be behind.
    pub fn of_run(conn: &Connection, run_id: &str, attempts: &[Value]) -> Positions {
        let read = || {
            let now = Applied::now(conn)?;
            // Not even looked at while nothing is enforced.
            if !now.in_force() {
                return Ok((now, vec![]));
            }
            let run = runs::get_run(conn, run_id)?.unwrap_or(Value::Null);
            Ok((Applied::for_run(conn, &run)?, position_limits::limits_of(conn, &run)?))
        };
        match read() {
            Ok((org, tries)) => Positions { org, attempts: attempts.to_vec(), tries, ..Positions::default() },
            Err(e) => Positions::unread(&e),
        }
    }

    pub(super) fn unread(error: &ApiError) -> Positions {
        logging::error("DISPATCH", "读不到职位限制，没有派工", json!({"error": format!("{error:?}")}));
        // A record that cannot be read says so itself; anything else is a failure of the database.
        let code = (error.status == axum::http::StatusCode::CONFLICT).then_some(error.code).flatten();
        Positions { unread: Some((told_unread(error), code)), ..Positions::default() }
    }

    /// What they allow; `Err`: that cannot be read, and why.
    pub fn read(&self) -> Result<&Applied, String> {
        self.unread.as_ref().map_or(Ok(&self.org), |(why, _)| Err(why.clone()))
    }

    /// How often `task` of the run may be tried, whoever does it.
    pub(super) fn tries_of(&self, task: &str) -> Option<i64> {
        self.tries.iter().find(|(id, _)| id == task).map(|(_, n)| *n)
    }

    /// Whether anything is asked of them.
    pub fn in_force(&self) -> bool {
        self.unread.is_some() || self.org.in_force()
    }

    /// Whether positions could not be read at all (as opposed to being read and refusing a member).
    pub fn is_unread(&self) -> bool {
        self.unread.is_some()
    }

    /// Why positions could not be read, and its error code (`ORG_UNREADABLE` / `ORG_NOT_READ`) where it has one.
    pub fn unread_info(&self) -> Option<(&str, Option<&'static str>)> {
        self.unread.as_ref().map(|(why, code)| (why.as_str(), *code))
    }

    /// What of them the user agrees to with a plan, for its digest; `null` while nothing is enforced.
    pub fn agreed(&self) -> Value {
        match &self.unread {
            Some((why, _)) => json!(why),
            None => json!(self.org.company()),
        }
    }

    fn way(&self, task: &str) -> Way {
        // Outside a run `Applied` knows of no way.
        self.ways.iter().find(|(id, _)| id == task).map_or_else(|| self.org.way_of(task), |(_, way)| *way)
    }
}

/// What positions keep a plan from: nothing of it is started while there is anything here.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// `OrgAssignmentRefusal` of each task the user gave to a member who may not take it.
    pub refused: Vec<Value>,
    /// The other tasks nobody may take: task id and why.
    pub nobody: Vec<(String, String)>,
    /// Nobody may, because it cannot be read what positions allow: the code of that, where it has one.
    pub unread: Option<&'static str>,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        self.refused.is_empty() && self.nobody.is_empty()
    }

    /// What a refusal for them is called. What cannot be read is told as that: another member or position would not help.
    pub fn code(&self) -> &'static str {
        self.unread.unwrap_or(if self.refused.is_empty() { NO_WORKERS_CODE } else { Code::AssignmentRefused.as_str() })
    }

    /// `PlanLimits`.
    pub fn told(&self) -> Value {
        let nobody: Vec<Value> = self.nobody.iter().map(|(id, why)| json!({"taskId": id, "message": why})).collect();
        json!({"refused": self.refused, "nobody": nobody})
    }

    /// Every one of them, by the titles of `tasks`; what is said of several tasks is said once.
    pub fn message(&self, tasks: &[Value]) -> String {
        let title = |id: &str| tasks.iter().find(|t| t["id"] == id).map_or(id, |t| s(t, "title")).to_string();
        let each = self.refused.iter().map(|r| (s(r, "taskId"), s(r, "message")));
        let mut by_reason: Vec<(&str, Vec<String>)> = Vec::new();
        for (id, why) in each.chain(self.nobody.iter().map(|(id, why)| (id.as_str(), why.as_str()))) {
            match by_reason.iter_mut().find(|(known, _)| *known == why) {
                Some((_, titles)) => titles.push(format!("“{}”", title(id))),
                None => by_reason.push((why, vec![format!("“{}”", title(id))])),
            }
        }
        by_reason.into_iter().map(|(why, titles)| format!("{}：{why}", titles.join("、"))).collect()
    }
}

/// Several refusals as one text. Where to change it is said once for all it is the same for.
fn sentences(refusals: &[String]) -> String {
    let mut by_place: Vec<(&str, Vec<&str>)> = Vec::new();
    for refusal in refusals {
        let (what, place) = refusal.trim_end_matches('。').rsplit_once('。').unwrap_or((refusal, ""));
        match by_place.iter_mut().find(|(known, _)| *known == place) {
            Some((_, all)) => all.push(what),
            None => by_place.push((place, vec![what])),
        }
    }
    let one = |(place, all): (&str, Vec<&str>)| format!("{}。{place}{}", all.join("；"), if place.is_empty() { "" } else { "。" });
    by_place.into_iter().map(one).collect()
}

/// Whether two places name the same member with the same model. A tool that uses its own default model is
/// the same as long as it does.
pub fn same(a: &Value, b: &Value) -> bool {
    ["agentId", "targetKind", "providerId", "modelId", "ownDefault"].iter().all(|key| a[key] == b[key])
}

/// A place as the texts of the kernel name it.
pub fn label(entry: &Value) -> String {
    let model = entry["modelId"].as_str().unwrap_or(OWN_DEFAULT);
    format!("{} · {model}", s(entry, "agentName"))
}

pub fn labels(entries: &[Value]) -> String {
    entries.iter().map(label).collect::<Vec<_>>().join("、")
}

pub fn shown(entries: &[Entry]) -> Vec<Value> {
    entries.iter().map(|e| e.shown.clone()).collect()
}

/// The list of `task` a run record keeps; empty when it has none.
pub fn kept(run: &Value, task: &str) -> Vec<Value> {
    run["routes"][task].as_array().cloned().unwrap_or_default()
}

fn key_of(route: &Value) -> String {
    format!("{}:{}:{}", s(route, "targetKind"), s(route, "agentId"), s(route, "modelId"))
}

/// The member the role of `task` asks for among `free`, else the one the plan names. What a member is good at says
/// its position, where that says anything, and else its `roleTag`.
fn preferred(task: &Value, free: &[&Value], org: &Applied) -> Option<String> {
    let specialty = match task["role"].as_str() {
        Some("design") => Some(r"(?i)设计|架构|design|architect"),
        Some("implement") => Some(r"(?i)编码|编程|开发|全栈|implement|developer"),
        Some("verify") => Some(r"(?i)验证|测试|审查|verify|test|\bqa\b"),
        Some("docs") => Some(r"(?i)文档|写作|docs|writer"),
        _ => None,
    };
    let specialists: Vec<&&Value> = specialty
        .and_then(|p| regex::Regex::new(p).ok())
        .map(|re| {
            let good = |a: &&&Value| org.good_at(s(a, "id"), s(task, "role")).unwrap_or_else(|| re.is_match(s(a, "roleTag")));
            free.iter().filter(good).collect()
        })
        .unwrap_or_default();
    let named = specialists.iter().find(|a| a["id"] == task["agentId"]).or(specialists.first()).and_then(|a| a["id"].as_str());
    named.or(task["agentId"].as_str()).map(str::to_string)
}

impl Crew {
    /// As they are now. `run_policy`: the rules a run was approved with; only "no paid services" can still
    /// be added to them. `asked`: the thinking level asked for all its tasks.
    pub fn read(
        state: &AppState,
        conn: &Connection,
        supervisor: &str,
        run_policy: Option<&Value>,
        asked: Option<Level>,
        positions: Positions,
    ) -> ApiResult<Crew> {
        let now = super::store::read_policy(conn)?;
        let mut policy = run_policy.filter(|p| p.is_object()).cloned().unwrap_or_else(|| now.clone());
        policy["workerCliOnly"] = json!(policy["workerCliOnly"] != false || now["workerCliOnly"] != false);
        let mut agents = state.agents_in(conn, Some(supervisor.to_string()))?;
        // What a tool printed about its model is no choice of anybody's: a task is started with `taskModel`.
        for agent in &mut agents {
            let Some(model) = agent["taskModel"].as_str().map(str::to_string) else { continue };
            agent["modelId"] = json!(model);
            if agent["quota"].is_object() {
                agent["quota"]["modelId"] = json!(model);
            }
        }
        let providers = repo::routing_providers(conn, &state.secrets)?;
        Ok(Crew { supervisor: supervisor.into(), agents, providers, policy, asked, positions })
    }

    /// The same for a plan in which the user names somebody for each of `tasks`.
    pub fn named<'a>(&self, tasks: impl Iterator<Item = &'a str>) -> Crew {
        let ways = tasks.map(|id| (id.to_string(), Way::Named)).collect();
        Crew { positions: Positions { ways, ..self.positions.clone() }, ..self.clone() }
    }

    /// The supervisor's id. A session may name him as its user typed it; while positions are enforced that must not
    /// make another member of him.
    fn lead(&self) -> &str {
        let found = if self.positions.in_force() { find_agent(&self.agents, &self.supervisor) } else { None };
        found.and_then(|a| a["id"].as_str()).unwrap_or(&self.supervisor)
    }

    /// The limit that keeps `member` from `task` when it comes `way`. The only place that asks for one.
    fn refusal(&self, task: &Value, member: &str, way: Way) -> Option<Refusal> {
        let taken = tasks_taken(&self.positions.attempts, member, s(task, "id"));
        self.positions.org.may_take(member, task, way, self.lead(), taken).err()
    }

    /// Why positions keep `member` from `task`: a limit on who may take it, or that the task was tried as often as the
    /// position of the member lets it be (P13).
    fn kept_from(&self, task: &Value, member: &str, way: Way) -> Option<String> {
        let name = self.name_of(member);
        self.refusal(task, member, way).map(|refusal| refusal.message(name)).or_else(|| {
            let last = self.positions.attempts.iter().rfind(|a| a["taskId"] == task["id"])?;
            // Delivered: nobody is asked for it again, as long as that stands.
            if last["after"].is_string() && last["invalidated"] != true {
                return None;
            }
            self.tried_out(task, member)
        })
    }

    /// Why `member` may not try `task` once more, when only its position says so (P13).
    pub(super) fn tried_out(&self, task: &Value, member: &str) -> Option<String> {
        let limit = self.positions.tries_of(s(task, "id")).unwrap_or(MAX_ATTEMPTS);
        let made = self.positions.attempts.iter().filter(|a| a["taskId"] == task["id"]).count() as i64;
        self.positions.org.tries_used_up(member, self.name_of(member), limit, made)
    }

    fn may(&self, task: &Value, member: &str, way: Way) -> bool {
        self.positions.unread.is_none() && self.kept_from(task, member, way).is_none()
    }

    pub(super) fn name_of<'a>(&'a self, member: &'a str) -> &'a str {
        self.agents.iter().find(|a| a["id"] == member).and_then(|a| a["displayName"].as_str()).unwrap_or(member)
    }

    /// Why positions keep `member` from `task` when it comes `way`, or that nobody can say what they allow. `None`: they
    /// do not.
    pub fn against_member(&self, task: &Value, member: &str, way: Way) -> Option<String> {
        if let Some((why, _)) = &self.positions.unread {
            return Some(why.clone());
        }
        self.kept_from(task, member, way)
    }

    /// Why positions let nobody do `task`, of those who could: the member the user named for it, every member, or the
    /// supervisor where no other is there. `None`: somebody may, or it is not for the positions.
    pub fn barred(&self, task: &Value, lock: Option<&str>) -> Option<String> {
        let way = self.positions.way(s(task, "id"));
        self.barred_by(task, lock, &|member| self.against_member(task, member, way))
    }

    /// `barred`, where `against` says why a member may not.
    fn barred_by(&self, task: &Value, lock: Option<&str>, against: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        if !self.positions.in_force() {
            return None;
        }
        if let Some((why, _)) = &self.positions.unread {
            return Some(why.clone());
        }
        if let Some(lock) = lock {
            return against(lock);
        }
        let (lead, others): (Vec<&Value>, Vec<&Value>) = self.able(task).into_iter().partition(|a| a["id"] == self.lead());
        let steps_back = !others.is_empty() && !lead.is_empty();
        let asked = if others.is_empty() { lead } else { others };
        let refusals: Vec<String> = asked.iter().map(|a| against(s(a, "id"))).collect::<Option<_>>()?;
        if refusals.is_empty() {
            return None;
        }
        let instead = if steps_back { "主控不会自己顶上，也可以指定别的成员，或换一位主控。" } else { "" };
        Some(format!("{}{instead}", sentences(&refusals)))
    }

    /// Which limits keep the members of `agreed` from `task` now; empty where none does.
    pub fn against(&self, task: &Value, agreed: &[Value]) -> String {
        let way = self.positions.way(s(task, "id"));
        let mut members: Vec<&str> = Vec::new();
        for member in agreed.iter().map(|a| s(a, "agentId")) {
            if !members.contains(&member) {
                members.push(member);
            }
        }
        sentences(&members.into_iter().filter_map(|m| self.kept_from(task, m, way)).collect::<Vec<_>>())
    }

    /// What positions keep a plan of `tasks` from, all of it at once; `locks`: whom the user named.
    pub fn limits(&self, tasks: &[Value], locks: &Map<String, Value>) -> Limits {
        if !self.positions.in_force() {
            return Limits::default();
        }
        let given: Vec<(&Value, &str, Way)> = match self.positions.unread {
            Some(_) => vec![],
            None => tasks.iter().filter_map(|t| Some((t, lock_of(locks, s(t, "id"))?, self.positions.way(s(t, "id"))))).collect(),
        };
        let refused = self.positions.org.refused_assignments(&given, self.lead());
        let refused: Vec<Value> = refused.iter().map(|(id, r)| r.for_task(id, self.name_of(&r.agent_id))).collect();
        let open = tasks.iter().filter(|t| !refused.iter().any(|r| r["taskId"] == t["id"]));
        let nobody = open.filter_map(|t| Some((s(t, "id").to_string(), self.barred(t, lock_of(locks, s(t, "id")))?))).collect();
        Limits { refused, nobody, unread: self.positions.unread.as_ref().and_then(|(_, code)| *code) }
    }

    /// Whoever could do `task` at all, the supervisor included.
    fn able(&self, task: &Value) -> Vec<&Value> {
        let here = |a: &&Value| {
            let ready = if a["kind"] == "cli" {
                !s(a, "executablePath").is_empty()
            } else {
                let service = |p: &str| self.providers.iter().any(|x| x["id"] == p && routing::has_credential(x));
                self.policy["workerCliOnly"] == false && !needs_workspace(task) && a["providerId"].as_str().is_some_and(service)
            };
            a["installed"] == true && role_matches(task, s(a, "id")) && ready
        };
        self.agents.iter().filter(here).collect()
    }

    /// Whether anybody could do `task`, whatever the models and their limits.
    pub fn anybody(&self, task: &Value) -> bool {
        !self.able(task).is_empty()
    }

    /// Whether `member` could do `task`, whatever its model.
    pub fn has(&self, task: &Value, member: &str) -> bool {
        self.able(task).iter().any(|a| a["id"] == member)
    }

    /// The list of `task` now; of `lock` alone when the user named who does it. Who is busy is on it too.
    /// The supervisor closes it: it does the task itself only while no other member is there (`onlyAlone`).
    /// A named member who cannot work now is on it all the same (`waits`): the task waits for that member.
    /// Whom positions do not let take it is not.
    pub fn entries(&self, task: &Value, lock: Option<&str>) -> Vec<Entry> {
        let way = self.positions.way(s(task, "id"));
        self.listed(task, lock, &|member| self.may(task, member, way))
    }

    /// `entries`, where `may` says whom positions let take the task.
    fn listed(&self, task: &Value, lock: Option<&str>, may: &dyn Fn(&str) -> bool) -> Vec<Entry> {
        let able = self.able(task);
        if let Some(lock) = lock {
            // Nor is such a member waited for: the task would wait for ever.
            if !may(lock) {
                return vec![];
            }
            let list = self.ranked(task, able.into_iter().filter(|a| a["id"] == lock).collect(), Some(lock), false);
            return if list.is_empty() { self.awaited(task, lock).into_iter().collect() } else { list };
        }
        let (mut lead, mut others): (Vec<&Value>, Vec<&Value>) = able.into_iter().partition(|a| a["id"] == self.lead());
        // Asked before the positions are: the supervisor does not step in for members who may not.
        let alone = others.is_empty();
        others.retain(|a| may(s(a, "id")));
        lead.retain(|a| may(s(a, "id")));
        let mut list = self.ranked(task, others, None, false);
        // Members are there, but all at their limits: the supervisor does not step in for that.
        if alone || !list.is_empty() {
            list.extend(self.ranked(task, lead, None, true));
        }
        list
    }

    /// The place of the CLI a user named, with the model it will be told, while it cannot work.
    fn awaited(&self, task: &Value, lock: &str) -> Option<Entry> {
        let agent = self.agents.iter().find(|a| a["id"] == lock && a["kind"] == "cli").filter(|_| role_matches(task, lock))?;
        let model = agent["modelId"].as_str().filter(|m| !m.is_empty()).unwrap_or("default-model");
        let own = agent["taskModel"].is_null() || !super::receipt::takes_model(lock);
        let route = json!({"targetKind": "cli", "agentId": lock, "agentName": agent["displayName"], "modelId": model,
            "tier": routing::classify(model).0});
        let mut entry = Entry { shown: self.told(&route, own, false), route };
        entry.shown["waits"] = json!(true);
        Some(entry)
    }

    /// `entries` of those who can work now: without the supervisor's while another member is there, and
    /// without a member that is waited for.
    pub fn usable(&self, task: &Value, lock: Option<&str>) -> Vec<Entry> {
        let way = self.positions.way(s(task, "id"));
        self.startable(task, lock, &|member| self.may(task, member, way))
    }

    /// `usable` for a task that is about to be given to another member on a recovery card, which is a way of its own (P9).
    pub fn takeover(&self, task: &Value, lock: Option<&str>) -> Vec<Entry> {
        self.startable(task, lock, &|member| self.may(task, member, Way::Recovery))
    }

    fn startable(&self, task: &Value, lock: Option<&str>, may: &dyn Fn(&str) -> bool) -> Vec<Entry> {
        let alone = !self.able(task).iter().any(|a| a["id"] != self.lead());
        let can = |e: &Entry| e.shown["waits"] != true && (alone || e.shown["onlyAlone"] != true);
        self.listed(task, lock, may).into_iter().filter(can).collect()
    }

    /// Routes `task` again and again among `pool`, each time without what was already chosen.
    fn ranked(&self, task: &Value, mut pool: Vec<&Value>, lock: Option<&str>, alone: bool) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut spent: HashSet<String> = HashSet::new();
        while !pool.is_empty() {
            let fresh: Vec<&Value> =
                pool.iter().filter(|a| !spent.contains(&format!("{}:{}:{}", s(a, "kind"), s(a, "id"), s(a, "modelId")))).copied().collect();
            let first =
                lock.map(str::to_string).or_else(|| preferred(task, if fresh.is_empty() { &pool } else { &fresh }, &self.positions.org));
            let agents: Vec<Value> = pool.iter().map(|a| (*a).clone()).collect();
            let providers: Vec<Value> =
                self.providers.iter().filter(|p| agents.iter().any(|a| a["providerId"] == p["id"])).cloned().collect();
            let mut route = routing::worker_route(self.lead(), &agents, &providers, &self.policy, first.as_deref(), &spent);
            let key = key_of(&route);
            let Some(agent) = pool.iter().find(|a| a["id"] == route["agentId"] && a["kind"] == route["targetKind"]).copied() else {
                // A model of a service no member is bound to: nobody could be started with it.
                if spent.insert(key) {
                    continue;
                }
                break;
            };
            let at_limit = routing::route_exhausted(&route, &agents, &providers, &self.policy);
            // Without routing by cost nobody takes over from a member at its limit.
            if at_limit && !routing::enabled(&self.policy) {
                break;
            }
            if at_limit || spent.contains(&key) {
                pool.retain(|a| a["id"] != agent["id"]);
                continue;
            }
            spent.insert(key);
            if agent["kind"] == "api" {
                self.settle(&mut route, agent, task);
                // The thinking level may come to a model that is on the list already.
                let key = key_of(&route);
                if out.iter().any(|e: &Entry| key_of(&e.route) == key) {
                    continue;
                }
                spent.insert(key);
            }
            // Not every tool can be told a model.
            let told = agent["kind"] != "cli" || super::receipt::takes_model(s(agent, "id"));
            let its_own = agent["kind"] == "cli" && route["modelId"] == agent["modelId"] && (agent["taskModel"].is_null() || !told);
            let own = its_own || route["modelId"] == "default-model";
            if own || told {
                if own {
                    route["ownDefault"] = json!(true);
                }
                out.push(Entry { shown: self.told(&route, own, alone), route: route.clone() });
            }
            if !routing::enabled(&self.policy) {
                pool.retain(|a| a["id"] != agent["id"]);
            }
        }
        out
    }

    /// The model a service will be asked for: the one of the route, else of its settings, else the default; and
    /// where routing by cost did not choose it, the stronger or lighter one the thinking level asks for.
    fn settle(&self, route: &mut Value, agent: &Value, task: &Value) {
        if route["providerId"].is_null() {
            route["providerId"] = agent["providerId"].clone();
        }
        let provider = self.providers.iter().find(|p| p["id"] == route["providerId"]).unwrap_or(&Value::Null);
        let given = |v: &Value| v.as_str().filter(|m| !m.is_empty() && *m != "default-model").map(str::to_string);
        let base = given(&route["modelId"]).or_else(|| given(&provider["selectedModel"])).unwrap_or_else(|| SERVICE_DEFAULT.into());
        let models: Vec<String> =
            provider["models"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let model = if LOCKED_STAGES.contains(&s(route, "stage")) {
            base.clone()
        } else {
            api_model::adaptive_model(&models, &base, Some(level(task, self.asked).as_str()))
        };
        route["tier"] = json!(routing::classify(&model).0);
        if model != base {
            route["insteadOf"] = json!(base);
        }
        route["modelId"] = json!(model);
    }

    fn told(&self, route: &Value, own: bool, alone: bool) -> Value {
        let mut e = Map::new();
        for key in ["agentId", "agentName", "targetKind", "providerId", "insteadOf"] {
            if !route[key].is_null() {
                e.insert(key.into(), route[key].clone());
            }
        }
        if own {
            e.insert("ownDefault".into(), json!(true));
        } else {
            e.insert("modelId".into(), route["modelId"].clone());
            e.insert("tier".into(), route["tier"].clone());
        }
        if alone {
            e.insert("onlyAlone".into(), json!(true));
        }
        Value::Object(e)
    }

    /// The lists of all `tasks`, by task: what an approval is given to and a run keeps.
    pub fn routes(&self, tasks: &[Value], locks: &Map<String, Value>) -> Value {
        let list = |t: &Value| (s(t, "id").to_string(), json!(shown(&self.entries(t, lock_of(locks, s(t, "id"))))));
        Value::Object(tasks.iter().map(list).collect())
    }
}

pub fn lock_of<'a>(locks: &'a Map<String, Value>, task: &str) -> Option<&'a str> {
    locks.get(task).and_then(Value::as_str).filter(|l| !l.is_empty())
}

/// What a run may do with a task when it goes on, and whether that is something else than was agreed to.
pub struct Next {
    pub entries: Vec<Value>,
    pub changed: bool,
}

/// Of what was agreed to, what still holds `now`; when none of it could start the task: all that would be done
/// instead. `ready`: who of `now` could start it at once. Somebody who is on the list but may not start it (the
/// supervisor while other members are there) does not hold it: going on would only stop and ask again. With
/// nobody at all, what was agreed to stays: the task waits for it.
pub fn next(agreed: Vec<Value>, now: Vec<Value>, ready: &[Value]) -> Next {
    let still: Vec<Value> = agreed.iter().filter(|a| now.iter().any(|n| same(a, n))).cloned().collect();
    if !still.is_empty() && (ready.is_empty() || still.iter().any(|a| ready.iter().any(|r| same(a, r)))) {
        return Next { entries: still, changed: false };
    }
    if now.is_empty() { Next { entries: agreed, changed: false } } else { Next { entries: now, changed: true } }
}

/// The lists `run` would go on with, by task. A task positions keep everybody from has an empty one: what was agreed to
/// does not wait for that. Who had the task is asked about it the way it came to him; anybody else takes it over, which
/// is a way of its own (P9), also where the user agreed to him as the next one.
pub fn resumed(crew: &Crew, run: &Value) -> Vec<(String, Next)> {
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let one = |t: &Value| {
        let (id, lock) = (s(t, "id"), lock_of(&locks, s(t, "id")));
        if halted(crew, run, t).is_some() {
            return (id.to_string(), Next { entries: vec![], changed: false });
        }
        let Some(had) = had(crew, run, t) else {
            return (id.to_string(), next(kept(run, id), shown(&crew.entries(t, lock)), &shown(&crew.usable(t, lock))));
        };
        // Whoever may start it later is asked the way on record again (`handed_over` writes that down), so he has to be
        // let by both while the task stays with who had it.
        let way = crew.positions.way(id);
        let stays = |m: &str| crew.may(t, m, way) && (m == had || crew.may(t, m, Way::Recovery));
        let over = |m: &str| m != had && crew.may(t, m, Way::Recovery);
        let ready = crew.startable(t, None, &stays);
        let kept_by = |may: &dyn Fn(&str) -> bool| kept(run, id).into_iter().filter(|e| may(s(e, "agentId"))).collect::<Vec<_>>();
        let (agreed, now, ready) = if on_list(&ready, &had) {
            (kept_by(&stays), crew.listed(t, None, &stays), ready)
        } else {
            match crew.startable(t, None, &over) {
                // Nobody can start it: it waits, for those of the list who may have it.
                none if none.is_empty() => (kept_by(&|m| stays(m) || over(m)), crew.listed(t, None, &stays), none),
                others => (kept_by(&over), crew.listed(t, None, &over), others),
            }
        };
        (id.to_string(), next(agreed, shown(&now), &shown(&ready)))
    };
    run["tasks"].as_array().into_iter().flatten().map(one).collect()
}

fn on_list(entries: &[Entry], member: &str) -> bool {
    entries.iter().any(|e| e.shown["agentId"] == member)
}

/// Who had `task` of `run`: who worked on it last, else who was to do it first by the list the user agreed to or, without
/// one, by the plan. Only asked where that makes a difference: positions are known, and the user named nobody for the
/// task, who would then do it or nobody.
fn had(crew: &Crew, run: &Value, task: &Value) -> Option<String> {
    let id = s(task, "id");
    if !crew.positions.org.in_force() || run["lockedAgentIds"][id].as_str().is_some_and(|l| !l.is_empty()) {
        return None;
    }
    let last = run["attempts"].as_array().into_iter().flatten().rfind(|a| a["taskId"] == id).map(|a| s(a, "agentId").to_string());
    let first = || kept(run, id).first().map(|e| s(e, "agentId").to_string());
    Some(last.or_else(first).unwrap_or_else(|| s(task, "agentId").to_string()))
}

/// Why positions let nobody go on with `task` of `run`; `None`: somebody may, or it is not for them.
pub fn halted(crew: &Crew, run: &Value, task: &Value) -> Option<String> {
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let Some(had) = had(crew, run, task) else { return crew.barred(task, lock_of(&locks, s(task, "id"))) };
    let way = crew.positions.way(s(task, "id"));
    crew.barred_by(task, None, &|m| crew.against_member(task, m, if m == had { way } else { Way::Recovery }))
}

/// The tasks of `run` that `lists`, made by [`resumed`], give to others than who had them. Whoever starts them later
/// asks as for a task that was taken over, so the record has to say so.
pub fn handed_over(crew: &Crew, run: &Value, lists: &[(String, Next)]) -> Vec<String> {
    let task = |id: &str| run["tasks"].as_array().into_iter().flatten().find(|t| t["id"] == id);
    let given = |(id, next): &&(String, Next)| {
        let had = task(id).and_then(|t| had(crew, run, t));
        !next.entries.is_empty() && had.is_some_and(|had| !next.entries.iter().any(|e| e["agentId"] == had.as_str()))
    };
    lists.iter().filter(given).map(|(id, _)| id.clone()).collect()
}

/// The first of `tasks` that nobody can do and nobody is waited for: its list is empty, and a yes to it would
/// be one to nothing.
pub fn nobody_for<'a>(tasks: &'a [Value], routes: &Value) -> Option<&'a Value> {
    tasks.iter().find(|t| routes[s(t, "id")].as_array().is_none_or(Vec::is_empty))
}

/// Who `task` of `run` can be given to by the user when nobody it was agreed for can do it any more. Where positions
/// let none of them take it over, those who could: the card names them with the reason, and offers nobody.
/// `None`: somebody can, or there is nobody else.
pub fn stuck(crew: &Crew, run: &Value, task: &Value) -> Option<Vec<String>> {
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let id = s(task, "id");
    let now = shown(&crew.usable(task, lock_of(&locks, id)));
    if now.is_empty() || kept(run, id).iter().any(|a| now.iter().any(|n| same(a, n))) {
        return None;
    }
    let over = shown(&crew.takeover(task, lock_of(&locks, id)));
    let now = if over.is_empty() { now } else { over };
    let mut members: Vec<String> = Vec::new();
    for entry in &now {
        if !members.iter().any(|m| m == s(entry, "agentId")) {
            members.push(s(entry, "agentId").into());
        }
    }
    Some(members)
}

#[cfg(test)]
#[path = "lineup_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "lineup_limits_tests.rs"]
mod limits_tests;
