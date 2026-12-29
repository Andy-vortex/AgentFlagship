//! What the organization is made of, as packages/shared/src/org.ts describes it, and the rules a
//! whole organization has to pass before it is stored (`Draft::check`). Parsing is strict: an
//! unknown field, a missing one or a wrong type is refused, both in a request and in the JSON
//! columns. Names are composed (NFC); then text follows the member profile's rules (`world::validate::clean_text`): the ends are
//! trimmed, lengths count Unicode code points, one line, no control or zero-width characters.

use std::collections::{HashMap, HashSet};

use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Deserializer, Serialize};

use crate::world::validate::{TextError, clean_text, is_agent_id, is_clean_text};

// Limits: `ORG_LIMITS` in packages/shared/src/org.ts (packages/ui/test/org-migration.test.ts
// compares the two), each as (min, max).
pub const POSITION_NAME: (usize, usize) = (1, 12);
pub const DEPARTMENT_NAME: (usize, usize) = (1, 16);
pub const RANK: (i64, i64) = (1, 9);
pub const PAY_MULTIPLIER_PCT: (i64, i64) = (50, 300);
pub const DUTY_SUMMARY: (usize, usize) = (1, 40);
pub const DUTY_ITEM: (usize, usize) = (1, 60);
pub const DUTY_TAG: (usize, usize) = (1, 12);
pub const PERSONAL_DUTY: (usize, usize) = (0, 60);
pub const WRITE_SCOPE: (usize, usize) = (1, 120);
pub const TIME_LIMIT_SECS: (i64, i64) = (30, 7200);
pub const MAX_TASKS_PER_RUN: (i64, i64) = (1, 12);
pub const MAX_ATTEMPTS: (i64, i64) = (1, 6);
pub const SKILL_KEY: (usize, usize) = (1, 120);
pub const MCP_TOOL: (usize, usize) = (1, 64);
pub const POSITIONS: (usize, usize) = (1, 32);
// How many at most.
pub const DEPARTMENTS_MAX: usize = 32;
pub const MEMBERS_MAX: usize = 500;
pub const DUTY_ITEMS_MAX: usize = 5;
pub const DUTY_TAGS_MAX: usize = 8;
pub const WRITE_SCOPES_MAX: usize = 20;
pub const SKILLS_MAX: usize = 100;
pub const MCP_TOOLS_MAX: usize = 32;
/// `exportBytes`: the largest file an import reads. As much as a request may carry: only
/// an organization stored right at that size can come out a little longer and be refused again.
pub const EXPORT_BYTES: usize = 2_097_152;

/// `ORG_BADGES`.
pub const BADGES: [&str; 11] = ["gray", "red", "orange", "amber", "green", "teal", "blue", "indigo", "purple", "pink", "gold"];
/// `ORG_PRESET_POSITION_IDS`: the positions the migration adds.
pub const PRESET_IDS: [&str; 5] = ["pos.chairman", "pos.gm", "pos.director", "pos.manager", "pos.staff"];
/// `ORG_USER_NODE`: `reportsTo` for the user, who is no member (no member id starts with `~`).
pub const USER_NODE: &str = "~user";
/// The largest whole number JavaScript keeps exactly.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// `OrgTaskRole`; lists of roles are kept in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskRole {
    Design,
    Implement,
    Verify,
    Docs,
}

/// A field that may be null but not absent.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

/// `OrgGrants` (P1–P15): what a position allows. It can only narrow what today's rules allow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Grants {
    pub can_supervise: bool,
    pub can_review: bool,
    pub can_write: bool,
    pub roles: Vec<TaskRole>,
    pub auto_dispatch: bool,
    pub advisable: bool,
    pub mentionable: bool,
    pub mcp_dispatchable: bool,
    pub recovery_pickable: bool,
    /// Path prefixes a delivery may touch; empty = no limit.
    pub write_scope: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub time_limit_secs: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub max_tasks_per_run: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub max_attempts: Option<i64>,
    /// P14 and P15: which of the project's granted skills (`plugins::skill_key`) and MCP tools (by name)
    /// may be used. Absent = no limit, as in everything stored before there were these two; empty = none
    /// at all. Left out when there is no limit, so that all of that stays what it was, byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_tools: Option<Vec<String>>,
}

/// `OrgDuties`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Duties {
    pub summary: String,
    pub items: Vec<String>,
    pub focus_roles: Vec<TaskRole>,
    pub tags: Vec<String>,
}

/// `OrgMemberLimits`: a member's own limits, absent = follow the position.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_scope: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tasks_per_run: Option<i64>,
}

/// `OrgRules`: G1 and G2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rules {
    pub subtree_dispatch: bool,
    pub reviewer_outranks: bool,
}

/// `OrgPositionInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Position {
    pub id: String,
    pub name: String,
    pub rank: i64,
    pub badge: String,
    pub grants: Grants,
    pub duties: Duties,
    pub pay_multiplier_pct: i64,
    pub sort_order: i64,
}

/// `OrgDepartmentInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Department {
    pub id: String,
    pub name: String,
    pub sort_order: i64,
}

/// `OrgMemberInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Member {
    pub agent_id: String,
    #[serde(deserialize_with = "nullable")]
    pub position_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub department_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub reports_to: Option<String>,
    pub personal_duty: String,
    pub limits: Limits,
}

/// The whole organization as the user edits it: `PutOrgRequest` without `revision` and
/// `acknowledge`, which the caller handles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    pub enforced: bool,
    pub rules: Rules,
    pub positions: Vec<Position>,
    pub departments: Vec<Department>,
    pub members: Vec<Member>,
}

/// Why a draft was refused: the field (`positions[0].name`) and a sentence for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
    /// The members the message is about: the id, and the name it has there (that of the tool). The page
    /// adds what the user calls them; the organization does not read profiles.
    pub members: Vec<(String, String)>,
}

impl Problem {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Problem { path: path.into(), message: message.into(), members: Vec::new() }
    }
}

fn problem(path: &str, message: impl Into<String>) -> Problem {
    Problem::new(path, message)
}

type Checked = Result<(), Problem>;

/// Every fault found, in the order the checks run.
type Found = Vec<Problem>;

/// Notes a fault; whether there was none.
fn note(found: &mut Found, checked: Checked) -> bool {
    checked.map_err(|problem| found.push(problem)).is_ok()
}

/// How many names one sentence says, and how many faults one answer: a file of 2 MB can hold thousands.
pub const LISTED: usize = 50;

fn text(path: &str, value: &mut String, (min, max): (usize, usize)) -> Checked {
    *value = clean_text(value, min, max).map_err(|error| {
        let why = match error {
            TextError::TooShort => "不能为空".into(),
            TextError::TooLong => format!("不能超过 {max} 个字"),
            TextError::Forbidden => "只能写一行，不能有换行或看不见的字符".into(),
        };
        problem(path, why)
    })?;
    Ok(())
}

/// A position's or department's name: composed (NFC) first, so two names that look the same and
/// differ only in how an accent or a Hangul syllable is written are one name. The interface does
/// the same (`cleanName` in packages/ui/src/components/org/orgDraft.ts).
fn composed(name: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc().normalize(name).into_owned()
}

/// Whether two positions of these names would be refused as two of one name (`Draft::check`).
pub fn same_name(a: &str, b: &str) -> bool {
    composed(a).trim() == composed(b).trim()
}

fn name(path: &str, value: &mut String, range: (usize, usize)) -> Checked {
    *value = composed(value);
    text(path, value, range)
}

fn number(path: &str, value: i64, (min, max): (i64, i64)) -> Checked {
    if (min..=max).contains(&value) { Ok(()) } else { Err(problem(path, format!("应在 {min} 到 {max} 之间"))) }
}

fn optional_number(path: &str, value: Option<i64>, range: (i64, i64)) -> Checked {
    value.map_or(Ok(()), |value| number(path, value, range))
}

fn at_most(path: &str, count: usize, max: usize) -> Checked {
    if count <= max { Ok(()) } else { Err(problem(path, format!("最多 {max} 项"))) }
}

fn roles(path: &str, roles: &[TaskRole]) -> Checked {
    let ordered = roles.windows(2).all(|pair| pair[0] < pair[1]);
    if ordered { Ok(()) } else { Err(problem(path, "任务角色不能重复，并按设计、实现、验证、文档的顺序写")) }
}

/// A path prefix a delivery may touch: relative, `/` between folders, ends with `/`.
pub(super) fn is_write_scope(prefix: &str) -> bool {
    let Some(folders) = prefix.strip_suffix('/') else { return false };
    is_clean_text(prefix)
        && !prefix.contains(['\\', ':'])
        && folders.split('/').all(|folder| !matches!(folder, "" | "." | "..") && folder.trim() == folder)
}

fn write_scope(found: &mut Found, path: &str, scope: &[String]) {
    note(found, at_most(path, scope.len(), WRITE_SCOPES_MAX));
    for (i, prefix) in scope.iter().enumerate() {
        let count = prefix.chars().count();
        if count < WRITE_SCOPE.0 || count > WRITE_SCOPE.1 || !is_write_scope(prefix) {
            found.push(problem(&format!("{path}[{i}]"), "应是项目里的文件夹，例如 src/ui/（用 / 分隔并以 / 结尾，不含 .. 和 \\）"));
        }
    }
}

/// `skill:<source>:<id>`, as `plugins::skill_key` writes it.
fn is_skill_key(key: &str) -> bool {
    let mut parts = key.split(':');
    parts.next() == Some("skill") && parts.clone().count() == 2 && parts.all(|part| !part.trim().is_empty()) && is_clean_text(key)
}

/// How a tool is named, not whether this kernel has it: a list may come from another version. One it does
/// not have lets nobody do more; `diagnose` tells of it.
fn is_tool_name(tool: &str) -> bool {
    tool.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// A list that narrows (P14, P15).
fn allowed(path: &str, list: Option<&[String]>, (max, length): (usize, (usize, usize)), good: fn(&str) -> bool, bad: &str) -> Checked {
    let list = list.unwrap_or_default();
    at_most(path, list.len(), max)?;
    let mut seen = HashSet::new();
    for (i, entry) in list.iter().enumerate() {
        if !(length.0..=length.1).contains(&entry.chars().count()) || !good(entry) {
            return Err(problem(&format!("{path}[{i}]"), bad));
        }
        if !seen.insert(entry) {
            return Err(problem(&format!("{path}[{i}]"), "重复了"));
        }
    }
    Ok(())
}

/// `<prefix>` and 16 lower-case hex digits.
fn is_generated_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

pub fn is_preset(position_id: &str) -> bool {
    PRESET_IDS.contains(&position_id)
}

/// The rows whose id an earlier one has.
fn unique<'a>(found: &mut Found, path: &str, field: &str, ids: impl Iterator<Item = &'a str>) {
    let mut seen = HashSet::new();
    for (i, id) in ids.enumerate() {
        if !seen.insert(id) {
            found.push(problem(&format!("{path}[{i}].{field}"), "重复了"));
        }
    }
}

/// The rows whose name an earlier one has. `None`: a name that was refused itself.
fn unique_names(found: &mut Found, path: &str, unit: &str, names: &[Option<&str>]) {
    let mut first = HashMap::new();
    for (i, name) in names.iter().enumerate() {
        let Some(name) = name else { continue };
        let with = *first.entry(name).or_insert(i);
        if with != i {
            let message = format!("第 {} {unit}「{name}」和第 {} {unit}重名了", i + 1, with + 1);
            found.push(problem(&format!("{path}[{i}].name"), message));
        }
    }
}

/// `names` joined, at most `LISTED` of them; `rest` says how many more there are.
fn listed(names: impl ExactSizeIterator<Item = String>, rest: impl Fn(usize) -> String) -> String {
    let more = names.len().saturating_sub(LISTED);
    let said = names.take(LISTED).collect::<Vec<_>>().join("、");
    if more == 0 { said } else { format!("{said}，{}", rest(more)) }
}

/// More rows than there may be: how many, and which ones are past the last that fits.
fn not_too_many(found: &mut Found, path: &str, unit: &str, max: usize, names: &[Option<&str>]) {
    if names.len() <= max {
        return;
    }
    let past = names.iter().enumerate().skip(max).map(|(i, name)| match name {
        Some(name) => format!("第 {} {unit}「{name}」", i + 1),
        None => format!("第 {} {unit}", i + 1),
    });
    let past = listed(past.collect::<Vec<_>>().into_iter(), |n| format!("后面还有 {n} {unit}"));
    found.push(problem(path, format!("一共有 {} {unit}，最多 {max} {unit}，多出来的是{past}", names.len())));
}

impl Position {
    /// Whether the name can be told: it passed its own check.
    fn check(&mut self, path: &str, found: &mut Found) -> bool {
        let at = |field: &str| format!("{path}.{field}");
        if !is_preset(&self.id) && !is_generated_id(&self.id, "pos_") {
            found.push(problem(&at("id"), "职位编号无效"));
        }
        let named = note(found, name(&at("name"), &mut self.name, POSITION_NAME));
        note(found, number(&at("rank"), self.rank, RANK));
        if !BADGES.contains(&self.badge.as_str()) {
            found.push(problem(&at("badge"), "没有这个徽章颜色"));
        }
        note(found, number(&at("payMultiplierPct"), self.pay_multiplier_pct, PAY_MULTIPLIER_PCT));
        note(found, number(&at("sortOrder"), self.sort_order, (-MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)));
        note(found, roles(&at("grants.roles"), &self.grants.roles));
        write_scope(found, &at("grants.writeScope"), &self.grants.write_scope);
        note(found, optional_number(&at("grants.timeLimitSecs"), self.grants.time_limit_secs, TIME_LIMIT_SECS));
        note(found, optional_number(&at("grants.maxTasksPerRun"), self.grants.max_tasks_per_run, MAX_TASKS_PER_RUN));
        note(found, optional_number(&at("grants.maxAttempts"), self.grants.max_attempts, MAX_ATTEMPTS));
        note(found, allowed(&at("grants.skills"), self.grants.skills.as_deref(), (SKILLS_MAX, SKILL_KEY), is_skill_key, "技能编号无效"));
        note(
            found,
            allowed(&at("grants.mcpTools"), self.grants.mcp_tools.as_deref(), (MCP_TOOLS_MAX, MCP_TOOL), is_tool_name, "工具名无效"),
        );
        note(found, text(&at("duties.summary"), &mut self.duties.summary, DUTY_SUMMARY));
        note(found, at_most(&at("duties.items"), self.duties.items.len(), DUTY_ITEMS_MAX));
        for (i, item) in self.duties.items.iter_mut().enumerate() {
            note(found, text(&at(&format!("duties.items[{i}]")), item, DUTY_ITEM));
        }
        note(found, roles(&at("duties.focusRoles"), &self.duties.focus_roles));
        note(found, at_most(&at("duties.tags"), self.duties.tags.len(), DUTY_TAGS_MAX));
        for (i, tag) in self.duties.tags.iter_mut().enumerate() {
            note(found, text(&at(&format!("duties.tags[{i}]")), tag, DUTY_TAG));
        }
        named
    }
}

impl Member {
    fn check(&mut self, path: &str, found: &mut Found) {
        let at = |field: &str| format!("{path}.{field}");
        if !is_agent_id(&self.agent_id) {
            found.push(problem(&at("agentId"), "成员编号无效"));
        }
        if let Some(to) = &self.reports_to {
            if to != USER_NODE && !is_agent_id(to) {
                found.push(problem(&at("reportsTo"), "汇报对象无效"));
            } else if *to == self.agent_id {
                found.push(problem(&at("reportsTo"), "不能汇报给自己"));
            }
        }
        note(found, text(&at("personalDuty"), &mut self.personal_duty, PERSONAL_DUTY));
        if let Some(scope) = &self.limits.write_scope {
            if scope.is_empty() {
                found.push(problem(&at("limits.writeScope"), "不能为空，不限制就去掉这一项"));
            }
            write_scope(found, &at("limits.writeScope"), scope);
        }
        note(found, optional_number(&at("limits.timeLimitSecs"), self.limits.time_limit_secs, TIME_LIMIT_SECS));
        note(found, optional_number(&at("limits.maxTasksPerRun"), self.limits.max_tasks_per_run, MAX_TASKS_PER_RUN));
    }
}

/// Of every circle of superiors the member that comes first in the list, in list order. Every member is
/// walked over once: a chain stops where an earlier one has been.
fn reporting_cycles(members: &[Member]) -> Vec<usize> {
    let row: HashMap<&str, usize> = members.iter().enumerate().map(|(i, m)| (m.agent_id.as_str(), i)).collect();
    // The walk that reached a member first.
    let mut reached: Vec<Option<usize>> = vec![None; members.len()];
    let mut circles = Vec::new();
    for start in 0..members.len() {
        let mut next = Some(start);
        while let Some(at) = next.filter(|&at| reached[at].is_none()) {
            reached[at] = Some(start);
            next = members[at].reports_to.as_deref().and_then(|to| row.get(to).copied());
        }
        // It ended on a member of its own walk: that member and its superiors are the circle.
        if let Some(meeting) = next.filter(|&at| reached[at] == Some(start)) {
            let (mut at, mut first) = (meeting, meeting);
            loop {
                first = first.min(at);
                at = members[at].reports_to.as_deref().and_then(|to| row.get(to).copied()).expect("on a circle");
                if at == meeting {
                    break;
                }
            }
            // One who reports to itself is told so by its own check.
            if members[first].reports_to.as_deref() != Some(&members[first].agent_id) {
                circles.push(first);
            }
        }
    }
    circles.sort_unstable();
    circles
}

impl Draft {
    /// The member holds a position that is not there (only after an edit by hand); such a draft cannot be saved.
    pub fn is_lost(&self, member: &Member) -> bool {
        member.position_id.as_ref().is_some_and(|id| !self.positions.iter().any(|p| p.id == *id))
    }

    /// Checks everything and leaves the draft as it is stored: texts trimmed, positions and
    /// departments by `sortOrder` and id, members by id. The first fault, if there is one; paths in a
    /// refusal name the order given.
    pub fn check(&mut self) -> Checked {
        self.check_all().map_err(|found| found.into_iter().next().expect("a fault"))
    }

    /// As `check`, with every fault. What they say of the content are names that passed their own
    /// check, never other words.
    pub fn check_all(&mut self) -> Result<(), Vec<Problem>> {
        fn told<'a>(names: impl Iterator<Item = &'a str>, good: &[bool]) -> Vec<Option<&'a str>> {
            names.zip(good).map(|(name, good)| good.then_some(name)).collect()
        }
        let mut found = Vec::new();

        if self.positions.len() < POSITIONS.0 {
            found.push(problem("positions", "至少保留一个职位"));
        }
        let mut faults = Vec::new();
        let good: Vec<bool> =
            self.positions.iter_mut().enumerate().map(|(i, p)| p.check(&format!("positions[{i}]"), &mut faults)).collect();
        let names = told(self.positions.iter().map(|p| p.name.as_str()), &good);
        not_too_many(&mut found, "positions", "个职位", POSITIONS.1, &names);
        found.append(&mut faults);
        unique(&mut found, "positions", "id", self.positions.iter().map(|p| p.id.as_str()));
        unique_names(&mut found, "positions", "个职位", &names);

        let good: Vec<bool> = self
            .departments
            .iter_mut()
            .enumerate()
            .map(|(i, department)| {
                let at = |field: &str| format!("departments[{i}].{field}");
                if !is_generated_id(&department.id, "dept_") {
                    faults.push(problem(&at("id"), "部门编号无效"));
                }
                let named = note(&mut faults, name(&at("name"), &mut department.name, DEPARTMENT_NAME));
                note(&mut faults, number(&at("sortOrder"), department.sort_order, (-MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)));
                named
            })
            .collect();
        let names = told(self.departments.iter().map(|d| d.name.as_str()), &good);
        not_too_many(&mut found, "departments", "个部门", DEPARTMENTS_MAX, &names);
        found.append(&mut faults);
        unique(&mut found, "departments", "id", self.departments.iter().map(|d| d.id.as_str()));
        unique_names(&mut found, "departments", "个部门", &names);

        let ids: Vec<Option<&str>> = self.members.iter().map(|m| Some(m.agent_id.as_str()).filter(|id| is_agent_id(id))).collect();
        not_too_many(&mut found, "members", "位成员", MEMBERS_MAX, &ids);
        let positions: HashSet<&str> = self.positions.iter().map(|p| p.id.as_str()).collect();
        let departments: HashSet<&str> = self.departments.iter().map(|d| d.id.as_str()).collect();
        for (i, member) in self.members.iter_mut().enumerate() {
            member.check(&format!("members[{i}]"), &mut found);
            if member.position_id.as_ref().is_some_and(|id| !positions.contains(id.as_str())) {
                found.push(problem(&format!("members[{i}].positionId"), "没有这个职位"));
            }
            if member.department_id.as_ref().is_some_and(|id| !departments.contains(id.as_str())) {
                found.push(problem(&format!("members[{i}].departmentId"), "没有这个部门"));
            }
        }
        unique(&mut found, "members", "agentId", self.members.iter().map(|m| m.agent_id.as_str()));
        for i in reporting_cycles(&self.members) {
            found.push(problem(&format!("members[{i}].reportsTo"), "汇报关系绕成了一圈"));
        }
        if !found.is_empty() {
            return Err(found);
        }

        self.positions.sort_by(|a, b| (a.sort_order, &a.id).cmp(&(b.sort_order, &b.id)));
        self.departments.sort_by(|a, b| (a.sort_order, &a.id).cmp(&(b.sort_order, &b.id)));
        self.members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        Ok(())
    }
}
