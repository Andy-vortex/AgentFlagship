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

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::complexity::{self, Level};
use super::managed::{needs_workspace, role_matches};
use super::{api_model, routing};
use crate::error::ApiResult;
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
pub struct Crew {
    pub supervisor: String,
    pub agents: Vec<Value>,
    pub providers: Vec<Value>,
    pub policy: Value,
    /// The thinking level asked for all tasks; `None`: each has its own.
    pub asked: Option<Level>,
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

/// The member the role of `task` asks for among `free`, else the one the plan names.
fn preferred(task: &Value, free: &[&Value]) -> Option<String> {
    let specialty = match task["role"].as_str() {
        Some("design") => Some(r"(?i)设计|架构|design|architect"),
        Some("implement") => Some(r"(?i)编码|编程|开发|全栈|implement|developer"),
        Some("verify") => Some(r"(?i)验证|测试|审查|verify|test|\bqa\b"),
        Some("docs") => Some(r"(?i)文档|写作|docs|writer"),
        _ => None,
    };
    let specialists: Vec<&&Value> = specialty
        .and_then(|p| regex::Regex::new(p).ok())
        .map(|re| free.iter().filter(|a| re.is_match(s(a, "roleTag"))).collect())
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
        Ok(Crew { supervisor: supervisor.into(), agents, providers, policy, asked })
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
    pub fn entries(&self, task: &Value, lock: Option<&str>) -> Vec<Entry> {
        let able = self.able(task);
        if let Some(lock) = lock {
            let list = self.ranked(task, able.into_iter().filter(|a| a["id"] == lock).collect(), Some(lock), false);
            return if list.is_empty() { self.awaited(task, lock).into_iter().collect() } else { list };
        }
        let (lead, others): (Vec<&Value>, Vec<&Value>) = able.into_iter().partition(|a| a["id"] == self.supervisor.as_str());
        let alone = others.is_empty();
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
        let alone = !self.able(task).iter().any(|a| a["id"] != self.supervisor.as_str());
        let can = |e: &Entry| e.shown["waits"] != true && (alone || e.shown["onlyAlone"] != true);
        self.entries(task, lock).into_iter().filter(can).collect()
    }

    /// Routes `task` again and again among `pool`, each time without what was already chosen.
    fn ranked(&self, task: &Value, mut pool: Vec<&Value>, lock: Option<&str>, alone: bool) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut spent: HashSet<String> = HashSet::new();
        while !pool.is_empty() {
            let fresh: Vec<&Value> =
                pool.iter().filter(|a| !spent.contains(&format!("{}:{}:{}", s(a, "kind"), s(a, "id"), s(a, "modelId")))).copied().collect();
            let first = lock.map(str::to_string).or_else(|| preferred(task, if fresh.is_empty() { &pool } else { &fresh }));
            let agents: Vec<Value> = pool.iter().map(|a| (*a).clone()).collect();
            let providers: Vec<Value> =
                self.providers.iter().filter(|p| agents.iter().any(|a| a["providerId"] == p["id"])).cloned().collect();
            let mut route = routing::worker_route(&self.supervisor, &agents, &providers, &self.policy, first.as_deref(), &spent);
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

/// The lists `run` would go on with, by task.
pub fn resumed(crew: &Crew, run: &Value) -> Vec<(String, Next)> {
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let one = |t: &Value| {
        let (id, lock) = (s(t, "id"), lock_of(&locks, s(t, "id")));
        (id.to_string(), next(kept(run, id), shown(&crew.entries(t, lock)), &shown(&crew.usable(t, lock))))
    };
    run["tasks"].as_array().into_iter().flatten().map(one).collect()
}

/// The first of `tasks` that nobody can do and nobody is waited for: its list is empty, and a yes to it would
/// be one to nothing.
pub fn nobody_for<'a>(tasks: &'a [Value], routes: &Value) -> Option<&'a Value> {
    tasks.iter().find(|t| routes[s(t, "id")].as_array().is_none_or(Vec::is_empty))
}

/// Who `task` of `run` can be given to by the user when nobody it was agreed for can do it any more.
/// `None`: somebody can, or there is nobody else.
pub fn stuck(crew: &Crew, run: &Value, task: &Value) -> Option<Vec<String>> {
    let locks = run["lockedAgentIds"].as_object().cloned().unwrap_or_default();
    let id = s(task, "id");
    let now = shown(&crew.usable(task, lock_of(&locks, id)));
    if now.is_empty() || kept(run, id).iter().any(|a| now.iter().any(|n| same(a, n))) {
        return None;
    }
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
