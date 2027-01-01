//! What positions allow at this moment (ext-roles.md 2 and 3), worked out and nothing else: this
//! file decides. `supervise::start_facts` writes down what a run began under (R3b) and asks for planning
//! (R4), `batch_review` before a review and its merge (R6), `lineup` for who may take a task (R5),
//! `position_limits` for what a member may deliver, how long and how often it tries (R7), and `skill_use` /
//! `mcp::tools` for skills and MCP tools (R9).
//!
//! - Positions only narrow. Every answer comes on top of the kernel's own rules, never instead of
//!   one, and none of them stands in for the user or for `delivery::independent`.
//! - While `enforced` is off there is no [`Company`] at all, and every question of [`Applied`]
//!   hands back what it was given. A member without a position, and without limits of its own, is
//!   not restricted either.
//! - A run is held to the organization as it was when the run began and as it is now; both have to
//!   allow. So tightening takes hold in the middle of a run, and loosening does not widen it.
//! - The switch is the user's way out: off, a run that began under limits is free of them at once,
//!   and what it began under is not even read. On again, it is held to that again.
//! - While it is on, what cannot be read is refused, never taken for "no limit".
//! - How a task came to its member is written down where it starts ([`stamp_ways`]) and read from the
//!   stored run ever after, never guessed. Where nothing is written, every way has to be open.
//!
//! A member has one position at most (`org_members.agent_id` is the primary key), so there is no
//! question of adding up or intersecting several.

use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::duty_block::clean;
use super::model::{self, Draft, Grants, Limits, Rules, TaskRole};
use super::{known, routes, store, unreadable};
use crate::error::{ApiError, ApiResult};

/// The key of the run record that keeps the organization a run began under. Absent = the run began
/// before there was one, or while nothing was enforced.
pub const RUN_KEY: &str = "org";
/// The key of the run record that keeps how each task came to its member: task id to [`Way::as_str`].
/// What starts a run writes it; a task without a word there is [`Way::Unknown`].
pub const WAYS_KEY: &str = "taskWays";
/// The rank of a member without a position, as in `diagnose`: nobody is lower.
const LOWEST_RANK: i64 = model::RANK.1;
/// Kernel tests see a stored `enforced` before `routes::ENFORCEABLE` is true, so that each block can
/// test its own call; the built kernel does not.
const APPLIED: bool = routes::ENFORCEABLE || cfg!(test);

/// Whether positions can be enforced in this build without touching the database.
pub fn is_applied() -> bool {
    APPLIED
}

/// The part of an enforced organization that decides something; also the form a run record keeps.
/// Names, ranks and permissions only: no duties, no pay, no departments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Company {
    rules: Rules,
    /// The positions somebody holds.
    positions: Vec<Held>,
    /// The members about whom something is said.
    members: Vec<Seat>,
    /// The members whose ids are the same, or differ in case alone ([`known::twins`]): nobody can say which of them is meant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    twins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Held {
    id: String,
    name: String,
    rank: i64,
    grants: Grants,
    /// `duties.focusRoles`: a preference among those who may, never a permission.
    #[serde(default)]
    focus_roles: Vec<TaskRole>,
    /// P14 and P15: what of the project's granted skills and MCP tools it may use; `None` = all of them.
    /// Kept here and not in `grants`; a record that has them there too is held to both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_tools: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Seat {
    agent_id: String,
    position_id: Option<String>,
    reports_to: Option<String>,
    limits: Limits,
}

/// What one member may do. For lists that narrow, `None` is "no limit" and an empty list is
/// "nothing": two write scopes without a common folder leave nothing, not everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub can_supervise: bool,
    pub can_review: bool,
    pub can_write: bool,
    pub roles: Vec<TaskRole>,
    pub auto_dispatch: bool,
    pub advisable: bool,
    pub mentionable: bool,
    pub mcp_dispatchable: bool,
    pub recovery_pickable: bool,
    /// Folders ending in `/`.
    pub write_scope: Option<Vec<String>>,
    pub time_limit_secs: Option<i64>,
    pub max_tasks_per_run: Option<i64>,
    pub max_attempts: Option<i64>,
    pub skills: Option<Vec<String>>,
    pub mcp_tools: Option<Vec<String>>,
}

impl Effective {
    /// `ORG_UNRESTRICTED_GRANTS`.
    pub fn unrestricted() -> Effective {
        Effective {
            can_supervise: true,
            can_review: true,
            can_write: true,
            roles: vec![TaskRole::Design, TaskRole::Implement, TaskRole::Verify, TaskRole::Docs],
            auto_dispatch: true,
            advisable: true,
            mentionable: true,
            mcp_dispatchable: true,
            recovery_pickable: true,
            write_scope: None,
            time_limit_secs: None,
            max_tasks_per_run: None,
            max_attempts: None,
            skills: None,
            mcp_tools: None,
        }
    }

    /// For a member whose position cannot be read: every permission closed, every list empty.
    fn nothing() -> Effective {
        Effective {
            can_supervise: false,
            can_review: false,
            can_write: false,
            roles: Vec::new(),
            auto_dispatch: false,
            advisable: false,
            mentionable: false,
            mcp_dispatchable: false,
            recovery_pickable: false,
            write_scope: Some(Vec::new()),
            time_limit_secs: None,
            max_tasks_per_run: None,
            max_attempts: None,
            skills: Some(Vec::new()),
            mcp_tools: Some(Vec::new()),
        }
    }

    fn of(position: &Held) -> Effective {
        let g = &position.grants;
        Effective {
            can_supervise: g.can_supervise,
            can_review: g.can_review,
            can_write: g.can_write,
            roles: g.roles.clone(),
            auto_dispatch: g.auto_dispatch,
            advisable: g.advisable,
            mentionable: g.mentionable,
            mcp_dispatchable: g.mcp_dispatchable,
            recovery_pickable: g.recovery_pickable,
            write_scope: (!g.write_scope.is_empty()).then(|| folders(&g.write_scope)),
            time_limit_secs: within(g.time_limit_secs, model::TIME_LIMIT_SECS),
            max_tasks_per_run: within(g.max_tasks_per_run, model::MAX_TASKS_PER_RUN),
            max_attempts: within(g.max_attempts, model::MAX_ATTEMPTS),
            skills: both(position.skills.clone(), g.skills.clone(), in_both),
            mcp_tools: both(position.mcp_tools.clone(), g.mcp_tools.clone(), in_both),
        }
    }

    /// What both allow.
    fn and(self, other: Effective) -> Effective {
        Effective {
            can_supervise: self.can_supervise && other.can_supervise,
            can_review: self.can_review && other.can_review,
            can_write: self.can_write && other.can_write,
            roles: self.roles.into_iter().filter(|r| other.roles.contains(r)).collect(),
            auto_dispatch: self.auto_dispatch && other.auto_dispatch,
            advisable: self.advisable && other.advisable,
            mentionable: self.mentionable && other.mentionable,
            mcp_dispatchable: self.mcp_dispatchable && other.mcp_dispatchable,
            recovery_pickable: self.recovery_pickable && other.recovery_pickable,
            write_scope: both(self.write_scope, other.write_scope, |a, b| common_paths(&a, &b)),
            time_limit_secs: both(self.time_limit_secs, other.time_limit_secs, i64::min),
            max_tasks_per_run: both(self.max_tasks_per_run, other.max_tasks_per_run, i64::min),
            max_attempts: both(self.max_attempts, other.max_attempts, i64::min),
            skills: both(self.skills, other.skills, in_both),
            mcp_tools: both(self.mcp_tools, other.mcp_tools, in_both),
        }
    }

    /// P14, by `plugins::skill_key`. On top of the project's grant, not instead of it.
    pub fn allows_skill(&self, key: &str) -> bool {
        self.skills.as_ref().is_none_or(|known| known.iter().any(|k| k == key))
    }

    /// P15, by the tool's name. On top of the project's grant, not instead of it.
    pub fn allows_tool(&self, tool: &str) -> bool {
        self.mcp_tools.as_ref().is_none_or(|known| known.iter().any(|k| k == tool))
    }
}

/// Two limits together, where `None` is no limit.
fn both<T>(a: Option<T>, b: Option<T>, join: impl FnOnce(T, T) -> T) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(join(a, b)),
        (a, b) => a.or(b),
    }
}

fn in_both(a: Vec<String>, b: Vec<String>) -> Vec<String> {
    a.into_iter().filter(|x| b.contains(x)).collect()
}

/// A stored number brought into its range: outside it (only after an edit by hand) 0 or less would
/// mean "no limit" further on.
fn within(value: Option<i64>, (min, max): (i64, i64)) -> Option<i64> {
    value.map(|value| value.clamp(min, max))
}

/// The folders that are written as they must be. Another one (only after an edit by hand) allows
/// nothing: an empty prefix would allow everything.
fn folders(scope: &[String]) -> Vec<String> {
    scope.iter().filter(|prefix| model::is_write_scope(prefix)).cloned().collect()
}

/// A file or folder of a write scope as `git_run::normalize_scope` reads it; `None` when it does not
/// stay below the project's folder.
fn plain_path(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path).trim_end_matches('/');
    let below = path.split('/').all(|part| !matches!(part, "" | "." | ".."));
    below.then(|| path.to_string())
}

/// Whether `path` lies wholly in `scope`.
fn covers(scope: &[String], path: &str) -> bool {
    let Some(path) = plain_path(path) else { return false };
    scope.iter().filter_map(|p| plain_path(p)).any(|allowed| format!("{path}/").starts_with(&format!("{allowed}/")))
}

/// What lies in both scopes. Entries are files or folders, with or without a `/` at the end.
fn common_paths(a: &[String], b: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for x in a.iter().filter_map(|p| plain_path(p)) {
        for y in b.iter().filter_map(|p| plain_path(p)) {
            let inner = if format!("{x}/").starts_with(&format!("{y}/")) {
                &x
            } else if format!("{y}/").starts_with(&format!("{x}/")) {
                &y
            } else {
                continue;
            };
            if !found.contains(inner) {
                found.push(inner.clone());
            }
        }
    }
    found
}

/// The permission or rule that refused: `OrgRefusalRule`. P11 only makes a number smaller; P13 is told where
/// a task was tried as often as it says ([`Applied::tries_used_up`]), and refuses no assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
    P8,
    P9,
    P10,
    P12,
    P13,
    G1,
    G2,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Rule::P1 => "P1",
            Rule::P2 => "P2",
            Rule::P3 => "P3",
            Rule::P4 => "P4",
            Rule::P5 => "P5",
            Rule::P6 => "P6",
            Rule::P7 => "P7",
            Rule::P8 => "P8",
            Rule::P9 => "P9",
            Rule::P10 => "P10",
            Rule::P12 => "P12",
            Rule::P13 => "P13",
            Rule::G1 => "G1",
            Rule::G2 => "G2",
        }
    }

    /// What the position or the member's own limits say, after its name.
    fn words(self) -> &'static str {
        match self {
            Rule::P1 => "不允许当主控",
            Rule::P2 => "不允许复核",
            Rule::P3 => "不允许接要改文件的任务",
            Rule::P4 => "不允许接这类任务",
            Rule::P5 => "只接指名派给他的任务，不参加自动派工",
            Rule::P6 => "不参加派工建议",
            Rule::P7 => "不接受用 @ 直接派活",
            Rule::P8 => "不接受主控通过工具直接派活",
            Rule::P9 => "不允许接手中断的任务",
            Rule::P10 => "只允许改指定的文件夹，这项任务超出了范围",
            Rule::P12 => "限制了每轮能接几项任务，这一轮已经满了",
            Rule::P13 => "限制了每个任务最多做几次，这个任务已经做满了",
            Rule::G1 => "不在当前主控的下属里，而主控只能派活给自己的下属",
            Rule::G2 => "职级没有高过这一轮所有干活的人，不能由他复核",
        }
    }
}

/// The code an answer or a blocked run carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// 409 when a supervisor is chosen, or is about to plan.
    SupervisorNotPermitted,
    /// 409 when a task is given to somebody.
    AssignmentRefused,
    /// `blockReason` of a run; the candidate is kept.
    ReviewNotPermitted,
    /// `blockReason` of a run; the candidate is kept.
    ReviewRank,
}

impl Code {
    pub const ALL: [Code; 4] = [Code::SupervisorNotPermitted, Code::AssignmentRefused, Code::ReviewNotPermitted, Code::ReviewRank];

    pub fn as_str(self) -> &'static str {
        match self {
            Code::SupervisorNotPermitted => "SUPERVISOR_NOT_PERMITTED",
            Code::AssignmentRefused => "ORG_ASSIGNMENT_REFUSED",
            Code::ReviewNotPermitted => "REVIEW_NOT_PERMITTED",
            Code::ReviewRank => "REVIEW_RANK",
        }
    }
}

/// A refusal: which limit stopped whom, and where to change it (ruling Q9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: Code,
    pub rule: Rule,
    pub agent_id: String,
    pub position_id: Option<String>,
    position_name: Option<String>,
    /// The position of the member is not there any more; with G2, the one of somebody who worked on the run.
    lost: bool,
    /// So `lost`, but because its id is another member's too but for case; with G2 likewise.
    twin: bool,
    /// With G2 and `lost`: who they are.
    whose: Vec<String>,
    /// Today's organization would allow it; the one the run began under does not.
    pub since_start: bool,
    /// The run does not say how the task came to the member, and one way it may have come is closed.
    pub way_unknown: bool,
}

impl Refusal {
    /// The same with the members of `whose` as the user knows them.
    pub fn naming(mut self, name_of: impl Fn(&str) -> String) -> Refusal {
        self.whose = self.whose.iter().map(|id| name_of(id)).collect();
        self
    }

    /// The sentence for the user; `name` is the member's display name.
    pub fn message(&self, name: &str) -> String {
        self.says(name, self.rule.words())
    }

    /// The same with other `words` of what the limit says.
    fn says(&self, name: &str, words: &str) -> String {
        let name = clean(name, 40);
        let what = match &self.position_name {
            _ if self.lost && self.rule == Rule::G2 => {
                let whose = if self.whose.is_empty() { String::new() } else { format!("（{}）", quoted(&self.whose)) };
                format!("这一轮干活的人里，有人的{}{whose}，比不出职级，不能由“{name}”复核", lost_words(self.twin))
            }
            _ if self.lost => format!("“{name}”的{}，不知道它允许什么，所以没有放行", lost_words(self.twin)),
            _ if matches!(self.rule, Rule::G1 | Rule::G2) => format!("“{name}”{words}"),
            Some(position) => {
                let own = if matches!(self.rule, Rule::P10 | Rule::P12) { "或个人限制" } else { "" };
                format!("“{name}”的职位“{}”{own}{words}", clean(position, model::POSITION_NAME.1))
            }
            None => format!("“{name}”的个人限制{words}"),
        };
        let place = if self.way_unknown {
            "这一轮没有记下这项任务是怎么派来的，所以按最严的规定算；重新发起这项任务就会记下。"
        } else if self.since_start {
            "这一轮按开始时的规定算，在“设置 → 团队 → 组织架构”里改了之后，要重新发起才算数。"
        } else {
            "可以在“设置 → 团队 → 组织架构”里改。"
        };
        format!("{what}。{place}")
    }

    /// `OrgAssignmentRefusal`.
    pub fn for_task(&self, task_id: &str, name: &str) -> Value {
        json!({ "taskId": task_id, "agentId": self.agent_id, "rule": self.rule.as_str(), "positionId": self.position_id,
                "message": self.message(name) })
    }
}

/// Why it is not known what a member may do.
pub(super) fn lost_words(twin: bool) -> &'static str {
    if twin { "编号和另一位成员一样，或者只差大小写，分不清是谁" } else { "职位在组织架构里找不到了" }
}

/// Names as a sentence lists them.
pub(super) fn quoted(names: &[String]) -> String {
    names.iter().map(|name| format!("“{}”", clean(name, 40))).collect::<Vec<_>>().join("、")
}

/// How a task comes to a member. Whoever starts a run says it in so many words; neither the task's id
/// nor anything else of the run stands in for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Nobody was named, the dispatcher picks (P5).
    Auto,
    /// The user locked the member: on the plan card or with a team template.
    Named,
    /// `@name` typed by the user (P7). The user's own order, so G1, which binds members, does not
    /// apply. Only for that: whatever a member starts is [`Way::Mcp`].
    Mention,
    /// A member giving work to another through MCP `dispatch_worker` (P8, and G1 below the member who
    /// asks: the session's supervisor, as workers run without MCP).
    Mcp,
    /// Taking over on a recovery card (P9).
    Recovery,
    /// Being suggested by dispatch advice, or given the task by an accepted one (P6).
    Advice,
    /// Nobody wrote it down, or nobody can read it: an old run, one edited by hand, a new start that
    /// forgot. Every way above is asked, and one that is closed refuses.
    Unknown,
}

impl Way {
    /// Every way that can be written down.
    pub const KNOWN: [Way; 6] = [Way::Auto, Way::Named, Way::Mention, Way::Mcp, Way::Recovery, Way::Advice];

    /// The word a run record keeps; `None` for [`Way::Unknown`], which is the absence of one.
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Way::Auto => Some("auto"),
            Way::Named => Some("named"),
            Way::Mention => Some("mention"),
            Way::Mcp => Some("mcp"),
            Way::Recovery => Some("recovery"),
            Way::Advice => Some("advice"),
            Way::Unknown => None,
        }
    }

    /// Given straight to a member, by the user's own `@` or by MCP `dispatch_worker`: no plan card comes before it.
    pub fn is_direct(self) -> bool {
        matches!(self, Way::Mention | Way::Mcp)
    }

    fn read(saved: &Value) -> Way {
        let word = saved.as_str();
        Way::KNOWN.into_iter().find(|way| word.is_some() && way.as_str() == word).unwrap_or(Way::Unknown)
    }
}

/// Writes how tasks came to their members into a run record that begins, or, on a recovery card, how
/// one of them came to another member; the other tasks keep their word. Written whether or not anything
/// is enforced, as it may be by the time the run goes on.
pub fn stamp_ways<'a>(run: &mut Map<String, Value>, ways: impl IntoIterator<Item = (&'a str, Way)>) {
    if !run.get(WAYS_KEY).is_some_and(Value::is_object) {
        run.insert(WAYS_KEY.into(), json!({}));
    }
    for (task_id, way) in ways {
        run[WAYS_KEY][task_id] = json!(way.as_str());
    }
}

/// What the record of a run that begins says for good, from its first save on: the organization of now
/// while it is enforced, and how each task came to its member. Without `ways` nothing is said of them.
/// A run that has a record is never given these later: what is missing there counts as unknown.
///
/// Only for `supervise::start_facts`, which asks first whether those the run needs have a position at all.
pub(super) fn facts_of(now: &Applied, ways: &[(String, Way)]) -> Map<String, Value> {
    let mut facts = Map::new();
    stamp(&mut facts, now.company());
    if !ways.is_empty() {
        stamp_ways(&mut facts, ways.iter().map(|(id, way)| (id.as_str(), *way)));
    }
    facts
}

/// Takes [`facts_of`] out of a run's evidence once they are stored. `runs::save_run` keeps the keys
/// a save does not name, so from here on only the record has them; as evidence they would come with
/// every later save and undo what a recovery card wrote in between.
pub fn leave_to_record(evidence: &mut Map<String, Value>) {
    for key in [RUN_KEY, WAYS_KEY] {
        evidence.shift_remove(key);
    }
}

fn role_of(task: &Value) -> Option<TaskRole> {
    match task["role"].as_str()? {
        "design" => Some(TaskRole::Design),
        "implement" => Some(TaskRole::Implement),
        "verify" => Some(TaskRole::Verify),
        "docs" => Some(TaskRole::Docs),
        _ => None,
    }
}

/// The kinds a task counts as: its role; none when it names none (a direct mention, the MCP tool); and
/// every kind when what it names is not one of them.
fn kinds_of(task: &Value) -> Vec<TaskRole> {
    match role_of(task) {
        Some(role) => vec![role],
        None if task["role"].is_null() => vec![],
        None => Effective::unrestricted().roles,
    }
}

/// The files a task names; `None` when they cannot be read, which no limit lets pass.
fn scope_of(task: &Value) -> Option<Vec<String>> {
    match &task["writeScope"] {
        Value::Null => Some(vec![]),
        Value::Array(paths) => paths.iter().map(|p| p.as_str().map(str::to_string)).collect(),
        _ => None,
    }
}

/// How many other tasks of the run `agent_id` already took, from the run's attempts (P12). Another
/// attempt at the same task is no other task.
pub fn tasks_taken(attempts: &[Value], agent_id: &str, task_id: &str) -> usize {
    let mut tasks: Vec<&str> =
        attempts.iter().filter(|a| a["agentId"] == agent_id).filter_map(|a| a["taskId"].as_str()).filter(|t| *t != task_id).collect();
    tasks.sort_unstable();
    tasks.dedup();
    tasks.len()
}

impl Company {
    /// The organization in force, or `None` while it is not enforced.
    pub fn of(draft: &Draft) -> Option<Company> {
        if !draft.enforced {
            return None;
        }
        let members: Vec<Seat> = draft
            .members
            .iter()
            .filter(|m| known::restricts(m))
            .map(|m| Seat {
                agent_id: m.agent_id.clone(),
                position_id: m.position_id.clone(),
                reports_to: m.reports_to.clone(),
                limits: m.limits.clone(),
            })
            .collect();
        let positions = draft
            .positions
            .iter()
            .filter(|p| members.iter().any(|m| m.position_id.as_ref() == Some(&p.id)))
            .map(|p| {
                let mut grants = p.grants.clone();
                let (skills, mcp_tools) = (grants.skills.take(), grants.mcp_tools.take());
                Held {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    rank: p.rank,
                    grants,
                    focus_roles: p.duties.focus_roles.clone(),
                    skills,
                    mcp_tools,
                }
            })
            .collect();
        Some(Company { rules: draft.rules, positions, members, twins: Vec::new() })
    }

    /// The member's row however its id was written in it (`known::row`): in data from before a write put it right,
    /// or in the record of a run from then.
    fn seat(&self, agent_id: &str) -> Option<&Seat> {
        let own = self.members.iter().find(|m| m.agent_id == agent_id);
        if self.is_twin(agent_id) {
            return own;
        }
        own.or_else(|| self.members.iter().find(|m| known::same(&m.agent_id, agent_id)))
    }

    /// The position held; `None` also when it is not there, which is not the same as none ([`Self::is_lost`]).
    fn position(&self, agent_id: &str) -> Option<&Held> {
        let held = self.seat(agent_id)?.position_id.as_deref()?;
        self.positions.iter().find(|p| p.id == held)
    }

    fn is_twin(&self, agent_id: &str) -> bool {
        known::is_twin(&self.twins, agent_id)
    }

    /// The member holds a position that is not there (only after an edit by hand: deleting one clears it
    /// from its members), or could be either of two. What is forbidden is not known, so nothing is allowed.
    fn is_lost(&self, agent_id: &str) -> bool {
        self.is_twin(agent_id) || self.seat(agent_id).is_some_and(|s| s.position_id.is_some()) && self.position(agent_id).is_none()
    }

    /// The position's grants narrowed by the member's own limits (P10 to P12, ruling Q7).
    pub fn effective(&self, agent_id: &str) -> Effective {
        if self.is_lost(agent_id) {
            return Effective::nothing();
        }
        let position = self.position(agent_id).map_or_else(Effective::unrestricted, Effective::of);
        let Some(limits) = self.seat(agent_id).map(|s| &s.limits) else { return position };
        position.and(Effective {
            write_scope: limits.write_scope.as_deref().map(folders),
            time_limit_secs: within(limits.time_limit_secs, model::TIME_LIMIT_SECS),
            max_tasks_per_run: within(limits.max_tasks_per_run, model::MAX_TASKS_PER_RUN),
            ..Effective::unrestricted()
        })
    }

    /// 1 is the highest; a member without a position has the lowest.
    fn rank(&self, agent_id: &str) -> i64 {
        self.position(agent_id).map_or(LOWEST_RANK, |p| p.rank)
    }

    /// G2: the reviewer ranks higher (a smaller number) than each of them. The same rank is not
    /// higher, so a reviewer without a position never is. Above nobody is not above everybody: a run
    /// that cannot say who worked on it is not reviewed, and neither is one by somebody whose position is
    /// lost, as his rank is with it.
    fn outranks(&self, reviewer: &str, executors: &[&str]) -> bool {
        !executors.is_empty() && !self.is_lost(reviewer) && executors.iter().all(|e| !self.is_lost(e) && self.rank(reviewer) < self.rank(e))
    }

    /// G1: `agent_id` reports to `leader`, directly or through others. Nobody is below itself. Takes
    /// one step per row at most, so a circle (a write refuses it) ends too.
    fn is_below(&self, leader: &str, agent_id: &str) -> bool {
        if self.is_twin(leader) || self.is_twin(agent_id) {
            return false;
        }
        let mut at = agent_id;
        for _ in 0..self.members.len() {
            match self.seat(at).and_then(|s| s.reports_to.as_deref()) {
                Some(to) if known::same(to, leader) => return !known::same(leader, agent_id),
                Some(to) => at = to,
                None => return false,
            }
        }
        false
    }

    fn refusal(&self, code: Code, rule: Rule, agent_id: &str) -> Refusal {
        let position = self.position(agent_id);
        Refusal {
            code,
            rule,
            agent_id: agent_id.into(),
            position_id: position.map(|p| p.id.clone()),
            position_name: position.map(|p| p.name.clone()),
            lost: self.is_lost(agent_id),
            twin: self.is_twin(agent_id),
            whose: Vec::new(),
            since_start: false,
            way_unknown: false,
        }
    }

    /// Which limit keeps `agent_id` from the task; see [`Applied::may_take`].
    fn against_taking(&self, agent_id: &str, task: &Value, way: Way, supervisor: &str, taken: usize) -> Option<Rule> {
        let e = self.effective(agent_id);
        let (open, rule) = match way {
            Way::Unknown => return Way::KNOWN.iter().find_map(|way| self.against_taking(agent_id, task, *way, supervisor, taken)),
            Way::Auto => (e.auto_dispatch, Rule::P5),
            Way::Named => (true, Rule::P5),
            Way::Mention => (e.mentionable, Rule::P7),
            Way::Mcp => (e.mcp_dispatchable, Rule::P8),
            Way::Recovery => (e.recovery_pickable, Rule::P9),
            Way::Advice => (e.advisable, Rule::P6),
        };
        if !open {
            return Some(rule);
        }
        let (kinds, scope) = (kinds_of(task), scope_of(task));
        let writes = kinds.iter().any(|kind| matches!(kind, TaskRole::Implement | TaskRole::Docs));
        if !e.can_write && (writes || scope.as_ref().is_none_or(|scope| !scope.is_empty())) {
            return Some(Rule::P3);
        }
        // A task without a role (a direct mention) is anybody's who may take any at all.
        if e.roles.is_empty() || kinds.iter().any(|kind| !e.roles.contains(kind)) {
            return Some(Rule::P4);
        }
        if let Some(allowed) = &e.write_scope
            && scope.is_none_or(|scope| scope.iter().any(|path| !covers(allowed, path)))
        {
            return Some(Rule::P10);
        }
        if e.max_tasks_per_run.is_some_and(|max| taken as i64 >= max) {
            return Some(Rule::P12);
        }
        (self.rules.subtree_dispatch && way != Way::Mention && !self.is_below(supervisor, agent_id)).then_some(Rule::G1)
    }
}

/// The organizations a question is put to: the one of now, and for a run also the one it began under.
/// `now` is `None` while nothing is enforced; then `start` is too, and every method below changes nothing.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    start: Option<Company>,
    now: Option<Company>,
    /// [`WAYS_KEY`] of the run asked about.
    ways: Value,
}

/// The organization if it is in force. Off, nothing but the switch is read, so rows damaged by hand
/// cannot disturb a kernel that does not use them; on, they are an error, and so is a switch that is not
/// there: nobody can say it was off. One transaction, as the MCP
/// process reads while the kernel writes.
pub(super) fn draft_in_force(conn: &Connection, applied: bool) -> rusqlite::Result<Option<Draft>> {
    read_in_force(conn, applied, || ())
}

/// [`draft_in_force`]; `between` runs after the switch was read and before the rest is, where a test lets
/// another process write.
pub(super) fn read_in_force(conn: &Connection, applied: bool, between: impl FnOnce()) -> rusqlite::Result<Option<Draft>> {
    if !applied {
        return Ok(None);
    }
    let _tx = if conn.is_autocommit() { Some(Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?) } else { None };
    let on = unreadable::limits_hold(conn)?;
    between();
    if on { Ok(Some(store::load(conn).inspect(|_| unreadable::was_read())?.draft)) } else { Ok(None) }
}

/// [`draft_in_force`] for the callers of this build.
pub(super) fn draft_now(conn: &Connection) -> rusqlite::Result<Option<Draft>> {
    draft_in_force(conn, APPLIED)
}

/// Writes the organization a run begins under into its record; nothing while nothing is enforced, so
/// the record is then exactly what it was.
pub fn stamp(run: &mut Map<String, Value>, company: Option<&Company>) {
    if let Some(company) = company {
        run.insert(RUN_KEY.into(), serde_json::to_value(company).expect("plain data"));
    }
}

fn unreadable(what: &str) -> ApiError {
    ApiError::conflict(format!("{what}，没有继续。请重新规划。"), None)
}

/// The organization a stored run began under. One that cannot be read is refused. A member who holds a
/// position the record does not have may do nothing in the run ([`Company::is_lost`]): what it forbade is
/// not known any more. That is about him alone; the others are held to what the record says of them.
pub(super) fn of_run(run: &Value) -> ApiResult<Option<Company>> {
    let Some(saved) = run.get(RUN_KEY).filter(|saved| !saved.is_null()) else { return Ok(None) };
    Company::deserialize(saved).ok().map(Some).ok_or_else(|| unreadable("这一轮保存的组织架构规定读不出来"))
}

/// Whether `run` is a record as `runs::get_run` reads it. `Run::snapshot` and `Run::evidence` are not:
/// they carry neither of these keys, nor what the run began under, and would pass for a run without limits.
fn is_stored(run: &Value) -> bool {
    run["runId"].as_str().is_some_and(|id| !id.is_empty()) && run["revision"].as_i64().is_some_and(|revision| revision > 0)
}

impl Applied {
    /// For what does not belong to a run: choosing a supervisor, planning, advice, approving.
    pub fn now(conn: &Connection) -> ApiResult<Applied> {
        let mut now = draft_now(conn).map_err(unreadable::refused)?.as_ref().and_then(Company::of);
        if let Some(company) = &mut now {
            company.twins = known::twins(conn).map_err(unreadable::refused_without_members)?;
        }
        Ok(Applied { now, ..Applied::default() })
    }

    /// For a run: `run` is its stored record, just read with `runs::get_run`, and is looked at only while
    /// the organization is enforced. Anything else, such as `Run::snapshot`, is refused.
    pub fn for_run(conn: &Connection, run: &Value) -> ApiResult<Applied> {
        let applied = Applied::now(conn)?;
        if !applied.in_force() {
            return Ok(applied);
        }
        if !is_stored(run) {
            return Err(unreadable("这一轮的记录不完整，核对不了开始时的组织架构规定"));
        }
        Ok(Applied { start: of_run(run)?, ways: run[WAYS_KEY].clone(), ..applied })
    }

    /// How the task came to its member, as the run's record says; [`Way::Unknown`] when it does not say,
    /// and always outside a run. The only place to take the way of a running run's task from.
    pub fn way_of(&self, task_id: &str) -> Way {
        Way::read(&self.ways[task_id])
    }

    /// The organization of now, to [`stamp`] on a run that begins.
    pub fn company(&self) -> Option<&Company> {
        self.now.as_ref()
    }

    /// Whether anything is restricted at all.
    pub fn in_force(&self) -> bool {
        self.now.is_some()
    }

    /// Whether the member holds a position that cannot be found now.
    pub(super) fn is_lost(&self, agent_id: &str) -> bool {
        self.now.as_ref().is_some_and(|c| c.is_lost(agent_id))
    }

    /// Whether that is because its id is another member's too but for case, now or when the run began.
    pub(super) fn is_twin(&self, agent_id: &str) -> bool {
        self.each().any(|c| c.is_twin(agent_id))
    }

    /// Whether it could not be found when the run began, which stays so whatever is changed since.
    pub(super) fn began_lost(&self, agent_id: &str) -> bool {
        self.start.as_ref().is_some_and(|c| c.is_lost(agent_id))
    }

    fn each(&self) -> impl Iterator<Item = &Company> {
        self.now.iter().chain(&self.start)
    }

    /// Asks both; the refusal of now comes first, as that is the one the user can change.
    fn ask(&self, code: impl Fn(Rule) -> Code, agent_id: &str, against: impl Fn(&Company) -> Option<Rule>) -> Result<(), Refusal> {
        let refused = |company: &Company| against(company).map(|rule| company.refusal(code(rule), rule, agent_id));
        if let Some(refusal) = self.now.as_ref().and_then(refused) {
            return Err(refusal);
        }
        match self.start.as_ref().and_then(refused) {
            Some(refusal) => Err(Refusal { since_start: true, ..refusal }),
            None => Ok(()),
        }
    }

    pub fn effective(&self, agent_id: &str) -> Effective {
        self.each().fold(Effective::unrestricted(), |all, company| all.and(company.effective(agent_id)))
    }

    /// P14: why the member called `name` may not use the skill `label`, granted to the project as `key`.
    pub fn skill_refusal(&self, agent_id: &str, name: &str, (key, label): (&str, &str)) -> Option<String> {
        self.against_use(agent_id, name, &format!("技能“{}”", clean(label, 60)), |e| e.allows_skill(key))
    }

    /// P15: why the member called `name` may not use the MCP tool `tool`, granted to the project.
    pub fn tool_refusal(&self, agent_id: &str, name: &str, tool: &str) -> Option<String> {
        self.against_use(agent_id, name, &format!("工具 {}", clean(tool, model::MCP_TOOL.1)), |e| e.allows_tool(tool))
    }

    fn against_use(&self, agent_id: &str, name: &str, what: &str, allows: impl Fn(&Effective) -> bool) -> Option<String> {
        let company = self.each().find(|company| !allows(&company.effective(agent_id)))?;
        let name = clean(name, 40);
        let why = match company.position(agent_id) {
            Some(position) => format!("“{name}”的职位“{}”不允许用{what}", clean(&position.name, model::POSITION_NAME.1)),
            None => format!("“{name}”的{}，不知道它允不允许用{what}，所以没有放行", lost_words(company.is_twin(agent_id))),
        };
        Some(format!("{why}。可以在“设置 → 团队 → 组织架构”里改。"))
    }

    /// P1.
    pub fn may_supervise(&self, agent_id: &str) -> Result<(), Refusal> {
        self.ask(|_| Code::SupervisorNotPermitted, agent_id, |c| (!c.effective(agent_id).can_supervise).then_some(Rule::P1))
    }

    /// P1 and P2 (only a supervisor reviews), then G2 against everybody who worked on the run.
    /// Whether the reviewer worked on it is not asked here: `delivery::independent` stays.
    pub fn may_review(&self, reviewer: &str, executors: &[&str]) -> Result<(), Refusal> {
        let code = |rule| if rule == Rule::G2 { Code::ReviewRank } else { Code::ReviewNotPermitted };
        self.ask(code, reviewer, |c| {
            let e = c.effective(reviewer);
            if !e.can_supervise {
                Some(Rule::P1)
            } else if !e.can_review {
                Some(Rule::P2)
            } else {
                (c.rules.reviewer_outranks && !c.outranks(reviewer, executors)).then_some(Rule::G2)
            }
        })
        .map_err(|refusal| {
            if refusal.rule != Rule::G2 {
                return refusal;
            }
            let gone = |e: &str| if refusal.since_start { self.began_lost(e) } else { self.is_lost(e) };
            let mut whose: Vec<String> = Vec::new();
            for e in executors.iter().filter(|e| gone(e)) {
                if !whose.iter().any(|known| known == e) {
                    whose.push(e.to_string());
                }
            }
            let twin = whose.iter().any(|e| self.is_twin(e));
            Refusal { lost: refusal.lost || !whose.is_empty(), twin, whose, ..refusal }
        })
    }

    /// Whether `agent_id` may be given `task`: the way it comes (P5 to P9), P3, P4, P10, P12 and G1.
    /// `taken`: how many other tasks of the run it has already ([`tasks_taken`]).
    pub fn may_take(&self, agent_id: &str, task: &Value, way: Way, supervisor: &str, taken: usize) -> Result<(), Refusal> {
        let asked = self.ask(|_| Code::AssignmentRefused, agent_id, |c| c.against_taking(agent_id, task, way, supervisor, taken));
        // P3, P4, P10 and P12 say the same of every way.
        asked.map_err(|refusal| {
            let by_way = matches!(refusal.rule, Rule::P5 | Rule::P6 | Rule::P7 | Rule::P8 | Rule::P9 | Rule::G1);
            Refusal { way_unknown: way == Way::Unknown && by_way, ..refusal }
        })
    }

    /// The members' assignments of a plan taken together, each with its way: each refused task with its refusal. A
    /// refused task does not count against P12 for the ones after it.
    pub fn refused_assignments(&self, assignments: &[(&Value, &str, Way)], supervisor: &str) -> Vec<(String, Refusal)> {
        let mut taken: Vec<&str> = Vec::new();
        let mut refused = Vec::new();
        for (task, agent_id, way) in assignments {
            let count = taken.iter().filter(|a| *a == agent_id).count();
            match self.may_take(agent_id, task, *way, supervisor, count) {
                Ok(()) => taken.push(agent_id),
                Err(refusal) => refused.push((task["id"].as_str().unwrap_or_default().to_string(), refusal)),
            }
        }
        refused
    }

    /// Whether the planner should be told of `agent_id`: it takes some kind of task without being
    /// named, and G1 lets this supervisor give it one.
    pub fn may_plan_for(&self, supervisor: &str, agent_id: &str) -> bool {
        self.each().all(|c| {
            let e = c.effective(agent_id);
            e.auto_dispatch && !e.roles.is_empty() && (!c.rules.subtree_dispatch || c.is_below(supervisor, agent_id))
        })
    }

    /// The write scope a delivery is checked against: the task's, narrowed by P10. A member who may
    /// not write (P3) delivers no file at all, also for a task that names no scope. Entries that were
    /// narrowed are in the form `git_run::normalize_scope` gives, without a `/` at the end.
    pub fn delivery_scope(&self, agent_id: &str, task_scope: Option<Vec<String>>) -> Option<Vec<String>> {
        let e = self.effective(agent_id);
        let allowed = if e.can_write { e.write_scope } else { Some(Vec::new()) };
        match (task_scope, allowed) {
            (scope, None) => scope,
            (None, Some(allowed)) => Some(common_paths(&allowed, &allowed)),
            (Some(scope), Some(allowed)) => Some(common_paths(&scope, &allowed)),
        }
    }

    /// Why the member may not have changed one of `files`, which it delivered, with the files its position
    /// allows; `None` where no limit of its own keeps it from any of them.
    pub fn delivery_refused(&self, agent_id: &str, name: &str, files: &[String]) -> Option<String> {
        let refusal = self
            .ask(
                |_| Code::AssignmentRefused,
                agent_id,
                |c| {
                    let e = c.effective(agent_id);
                    if !e.can_write {
                        return (!files.is_empty()).then_some(Rule::P3);
                    }
                    let allowed = e.write_scope?;
                    files.iter().any(|file| !covers(&allowed, file)).then_some(Rule::P10)
                },
            )
            .err()?;
        Some(match refusal.rule {
            Rule::P3 => refusal.says(name, "不允许改文件"),
            _ => match self.effective(agent_id).write_scope.unwrap_or_default() {
                allowed if allowed.is_empty() => refusal.says(name, "没有留下任何可以改的文件夹"),
                allowed => refusal.says(name, &format!("只允许改 {}", allowed.join("、"))),
            },
        })
    }

    /// Whether a limit is lost: the member holds a position that is not there (only after an edit by hand), so
    /// nobody knows any more what it forbade.
    pub fn lost_position(&self, agent_id: &str) -> bool {
        self.each().any(|c| c.seat(agent_id).is_some_and(|s| s.position_id.is_some()) && c.position(agent_id).is_none())
    }

    /// Whether the organization the run began under (`start`) itself forbids `agent_id` from changing any of
    /// `files`. When `true`, relaxing the current organization cannot make these files collectible in this run.
    pub fn start_forbids_delivery(&self, agent_id: &str, files: &[String]) -> bool {
        let Some(start) = &self.start else { return false };
        if start.is_lost(agent_id) {
            return true;
        }
        let e = start.effective(agent_id);
        if !e.can_write {
            return !files.is_empty();
        }
        e.write_scope.is_some_and(|allowed| files.iter().any(|file| !covers(&allowed, file)))
    }

    /// Whether the organization the run began under (`start`) already caps `agent_id` at `made` attempts or
    /// fewer. When `true`, relaxing the current organization cannot give `agent_id` another try in this run.
    pub fn start_forbids_tries(&self, agent_id: &str, made: i64) -> bool {
        let Some(start) = &self.start else { return false };
        start.is_lost(agent_id) || start.effective(agent_id).max_attempts.is_some_and(|max| max <= made)
    }

    /// P11: the time limit of one task in seconds. `global` is `workerTimeoutSeconds`, where 0 is no
    /// limit, so the smaller number is not always the stricter one.
    pub fn time_limit(&self, agent_id: &str, global: i64) -> i64 {
        match self.effective(agent_id).time_limit_secs {
            Some(own) if global <= 0 => own,
            Some(own) => own.min(global),
            None => global,
        }
    }

    /// P13: how many attempts a task gets from `agent_id`; `limit` is `managed::attempt_limit`.
    pub fn attempt_limit(&self, agent_id: &str, limit: i64) -> i64 {
        self.effective(agent_id).max_attempts.map_or(limit, |own| own.min(limit))
    }

    /// Why there is no further attempt at a task by the member after `made` of them, as `limit` without positions
    /// would still allow one; `None` where it is not the member's position that says so.
    pub fn tries_used_up(&self, agent_id: &str, name: &str, limit: i64, made: i64) -> Option<String> {
        let own = self.attempt_limit(agent_id, limit);
        if made < own || made >= limit {
            return None;
        }
        let used_up = |c: &Company| c.effective(agent_id).max_attempts.is_some_and(|max| max <= made).then_some(Rule::P13);
        let refusal = self.ask(|_| Code::AssignmentRefused, agent_id, used_up).err()?;
        Some(refusal.says(name, &format!("规定每个任务最多做 {own} 次，这个任务已经做了 {made} 次")))
    }

    /// Whether the position says the member is good at `role`; `None` when it says nothing, and the
    /// member's `roleTag` decides as before. Only an order among those who may.
    pub fn good_at(&self, agent_id: &str, role: &str) -> Option<bool> {
        let focus = &self.now.as_ref()?.position(agent_id)?.focus_roles;
        (!focus.is_empty()).then(|| role_of(&json!({ "role": role })).is_some_and(|role| focus.contains(&role)))
    }
}

#[cfg(test)]
impl Applied {
    /// Two organizations given directly.
    pub fn sample(start: Option<&Draft>, now: Option<&Draft>) -> Applied {
        Applied::between(start.and_then(Company::of), now.and_then(Company::of))
    }

    /// The same as a run keeps them.
    pub fn between(start: Option<Company>, now: Option<Company>) -> Applied {
        Applied { start: start.filter(|_| now.is_some()), now, ways: Value::Null }
    }
}
