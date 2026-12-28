//! The export file (`OrgExportDocument`) and what importing one would change (ruling Q8).
//!
//! A file comes from anybody, so it is read as untrusted data: its size and nesting are limited, a
//! field written twice, an unknown, missing or mistyped one is refused, and everything in it then
//! passes the same checks as an edit (`Draft::check_all`). It has no `enforced`: an import always leaves
//! the switch off. Refusals name the place in the file, and of its words only the names of positions,
//! departments and members that passed their own check (short, one line, nothing hidden).
//!
//! An import has two steps, both reading the same file: the check, which stores nothing and answers
//! with every change, and the import itself once the user has seen them. Salary multipliers change
//! only where the user said so row by row (`pay`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::Serialize;
use serde::de::{DeserializeOwned, DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};

use super::known::{self, Renamed};
use super::model::{self, Department, Draft, Member, Position, Problem, Rules, USER_NODE};
use super::pay::USUAL_PCT;

/// `ORG_EXPORT_FORMAT`.
pub const FORMAT: &str = "agentflagship-org-v1";
/// What every version of the format starts with.
const FORMAT_FAMILY: &str = "agentflagship-org-v";
/// The rank of a member without a position, as in `diagnose`: nobody is lower.
const LOWEST_RANK: i64 = 9;
/// The document itself nests five deep (`positions[0].grants.roles`).
const MAX_DEPTH: usize = 8;
/// The fields of the document that hold others: what the place of a refusal is made of.
const PARTS: [&str; 7] = ["rules", "positions", "departments", "members", "grants", "duties", "limits"];

/// An export file after its shape was checked; the rules of a whole organization come with `check`.
pub struct Document {
    rules: Rules,
    positions: Vec<Position>,
    departments: Vec<Department>,
    /// None: the file says nothing about who holds which position.
    members: Option<Vec<Member>>,
}

fn problem(path: &str, message: &str) -> Problem {
    Problem::new(path, message)
}

// ---- reading ---------------------------------------------------------------------------------

/// Reads any JSON value, but neither a repeated field nor deep nesting; `found` keeps the reason.
struct Strict<'a> {
    depth: usize,
    path: String,
    found: &'a RefCell<Option<Problem>>,
}

impl Strict<'_> {
    fn refuse<E: Error>(&self, path: &str, message: &str) -> E {
        *self.found.borrow_mut() = Some(problem(path, message));
        E::custom("refused")
    }

    fn inside<E: Error>(&self, path: String) -> Result<Strict<'_>, E> {
        if self.depth == MAX_DEPTH {
            return Err(self.refuse("", "一层套一层，套得太深了"));
        }
        Ok(Strict { depth: self.depth + 1, path, found: self.found })
    }
}

impl<'de> DeserializeSeed<'de> for Strict<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Strict<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut list = Vec::new();
        while let Some(item) = items.next_element_seed(self.inside(format!("{}[{}]", self.path, list.len()))?)? {
            list.push(item);
        }
        Ok(list.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        let mut map = Map::new();
        while let Some(key) = fields.next_key::<String>()? {
            if map.contains_key(&key) {
                return Err(self.refuse(&self.path, "同一项写了两遍"));
            }
            // A field nobody knows is refused later; its name does not get into the answer.
            let known = PARTS.contains(&key.as_str());
            let path = match (known, self.path.is_empty()) {
                (false, _) => self.path.clone(),
                (true, true) => key.clone(),
                (true, false) => format!("{}.{key}", self.path),
            };
            let value = fields.next_value_seed(self.inside(path)?)?;
            map.insert(key, value);
        }
        Ok(map.into())
    }
}

fn json(text: &str) -> Result<Value, Problem> {
    let found = RefCell::new(None);
    let mut source = serde_json::Deserializer::from_str(text);
    let value = Strict { depth: 0, path: String::new(), found: &found }.deserialize(&mut source);
    match value.and_then(|value| source.end().map(|()| value)) {
        Ok(value) => Ok(value),
        Err(_) => Err(found.into_inner().unwrap_or_else(|| problem("", "文件不完整，或不是 JSON 格式"))),
    }
}

/// `value` as a `T` that says exactly the same: serde alone would also take a list for an object.
fn exact<T: DeserializeOwned + Serialize>(value: Option<Value>, path: &str) -> Result<T, Problem> {
    let shape = || problem(path, "内容不完整、类型不对，或有不认识的项");
    let value = value.ok_or_else(shape)?;
    let parsed = T::deserialize(&value).map_err(|_| shape())?;
    if serde_json::to_value(&parsed).is_ok_and(|same| same == value) { Ok(parsed) } else { Err(shape()) }
}

pub(super) fn list<T: DeserializeOwned + Serialize>(value: Option<Value>, path: &str) -> Result<Vec<T>, Problem> {
    let items: Vec<Value> = exact(value, path)?;
    items.into_iter().enumerate().map(|(i, item)| exact(Some(item), &format!("{path}[{i}]"))).collect()
}

/// Reads an export file.
pub fn read(text: &str) -> Result<Document, Problem> {
    if text.len() > model::EXPORT_BYTES {
        return Err(problem("", "文件太大了，最大 2 MB"));
    }
    let Value::Object(mut fields) = json(text)? else { return Err(problem("", "这不是组织架构的导出文件")) };
    // First, so that a file of a later version is not told off for a field this one does not know.
    match fields.remove("format").as_ref().and_then(Value::as_str) {
        Some(FORMAT) => {}
        Some(other) if other.starts_with(FORMAT_FAMILY) => {
            return Err(problem("format", "这个文件是另一个版本导出的，这一版认不出来；请更新 AgentFlagship 后再导入"));
        }
        _ => return Err(problem("format", "这不是组织架构的导出文件")),
    }
    let document = Document {
        rules: exact(fields.remove("rules"), "rules")?,
        positions: list(fields.remove("positions"), "positions")?,
        departments: list(fields.remove("departments"), "departments")?,
        members: fields.remove("members").map(|members| list(Some(members), "members")).transpose()?,
    };
    if fields.is_empty() { Ok(document) } else { Err(problem("", "有不认识的项")) }
}

impl Document {
    /// Gives the file's members the ids `known` has for them (`known::recognize`).
    pub fn recognize(&mut self, known: &[&str]) -> Vec<Renamed> {
        self.members.as_mut().map(|members| known::recognize(members, known)).unwrap_or_default()
    }

    /// The organization the import would store in place of `current`: checked, in stored order and
    /// never enforced. A file without assignments keeps the current ones, less the positions and
    /// departments that go (as a template does). Refused with everything that is wrong.
    pub fn draft(self, current: &Draft) -> Result<Draft, Vec<Problem>> {
        let Document { rules, positions, departments, members } = self;
        let members = members.unwrap_or_else(|| {
            let mut members = current.members.clone();
            for member in &mut members {
                member.position_id.take_if(|id| !positions.iter().any(|p| p.id == *id));
                member.department_id.take_if(|id| !departments.iter().any(|d| d.id == *id));
            }
            members
        });
        let mut draft = Draft { enforced: false, rules, positions, departments, members };
        draft.check_all()?;
        Ok(draft)
    }
}

/// The stored organization as an export file: no `enforced`, revision or times, and of a member the
/// id and what the organization says about it, nothing from its profile or connection.
pub fn export(draft: &Draft, members: bool) -> Value {
    let mut document = json!({ "format": FORMAT, "rules": draft.rules, "positions": draft.positions, "departments": draft.departments });
    if members {
        document["members"] = json!(draft.members);
    }
    document
}

// ---- what would change -----------------------------------------------------------------------

/// The fields of a row by their dotted names (`grants.canReview`), without its id.
fn flat(row: &impl Serialize) -> Map<String, Value> {
    let Value::Object(row) = serde_json::to_value(row).expect("plain data") else { return Map::new() };
    let mut fields = Map::new();
    for (key, value) in row {
        match value {
            Value::Object(inner) => fields.extend(inner.into_iter().map(|(name, value)| (format!("{key}.{name}"), value))),
            _ if key == "id" || key == "agentId" => {}
            value => drop(fields.insert(key, value)),
        }
    }
    fields
}

/// [`flat`], with the two lists a position leaves out when they do not limit it.
fn position_fields(position: &Position) -> Map<String, Value> {
    let mut fields = flat(position);
    for list in ["grants.skills", "grants.mcpTools"] {
        fields.entry(list).or_insert(Value::Null);
    }
    fields
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// Whether `after` allows more than `before` in one field. Text and order never do; a rank is `rank_gives`.
fn allows_more(field: &str, before: &Value, after: &Value) -> bool {
    match field.rsplit('.').next().unwrap_or(field) {
        "roles" => strings(after).iter().any(|role| !strings(before).contains(role)),
        "writeScope" => {
            // No folder named: every folder.
            let (before, after) = (strings(before), strings(after));
            !before.is_empty() && (after.is_empty() || after.iter().any(|folder| !before.iter().any(|b| folder.starts_with(b))))
        }
        // `null`: no limit; an empty list allows nothing.
        "skills" | "mcpTools" => {
            before.is_array() && (after.is_null() || strings(after).iter().any(|entry| !strings(before).contains(entry)))
        }
        "timeLimitSecs" | "maxTasksPerRun" | "maxAttempts" => before.as_i64().is_some_and(|b| after.as_i64().is_none_or(|a| a > b)),
        "payMultiplierPct" => after.as_i64() > before.as_i64(),
        "subtreeDispatch" | "reviewerOutranks" => *before == json!(true) && *after == json!(false),
        _ if field.starts_with("grants.") => *before == json!(false) && *after == json!(true),
        _ => false,
    }
}

/// What to point out in a new position, which has nothing to be compared with: it may lead, review
/// or be sent tasks by the supervisor's tools, may write anywhere, or earns more than usual.
fn stands_out(field: &str, value: &Value) -> bool {
    match field {
        "grants.canSupervise" | "grants.canReview" | "grants.mcpDispatchable" => *value == json!(true),
        "grants.writeScope" => strings(value).is_empty(),
        "payMultiplierPct" => value.as_i64() > Some(USUAL_PCT),
        _ => false,
    }
}

fn field(name: &str, before: Value, after: Value, wider: bool) -> Value {
    json!({ "field": name, "before": before, "after": after, "wider": wider })
}

/// One `OrgImportChange`, or None when nothing differs. `wider` decides about a field that differs.
fn change(
    subject: &str,
    id: Option<&str>,
    before: Option<Map<String, Value>>,
    after: Option<Map<String, Value>>,
    wider: impl Fn(&str, &Value, &Value) -> bool,
) -> Option<Value> {
    let kind = match (&before, &after) {
        (None, _) => "added",
        (_, None) => "removed",
        _ => "changed",
    };
    let (before, after) = (before.unwrap_or_default(), after.unwrap_or_default());
    let names = after.keys().chain(before.keys().filter(|name| !after.contains_key(*name)));
    let of = |fields: &Map<String, Value>, name: &str| fields.get(name).cloned().unwrap_or_default();
    let fields: Vec<Value> = names
        .map(|name| (name, of(&before, name), of(&after, name)))
        .filter(|(_, before, after)| kind != "changed" || before != after)
        .map(|(name, before, after)| {
            let wider = wider(name, &before, &after);
            field(name, before, after, wider)
        })
        .collect();
    if fields.is_empty() && kind == "changed" {
        return None;
    }
    let mut change = json!({ "subject": subject, "change": kind, "fields": fields });
    if let Some(id) = id {
        change["id"] = json!(id);
    }
    if let Some(name) = after.get("name").or(before.get("name")) {
        change["name"] = name.clone();
    }
    Some(change)
}

/// The changes to one kind of row: new and changed ones in the new order, then those that go.
fn rows<T: Serialize>(
    subject: &str,
    (old, new): (&[T], &[T]),
    id: impl Fn(&T) -> &str,
    fields: impl Fn(&T, bool) -> Map<String, Value>,
    wider: impl Fn(&str, &str, &Value, &Value) -> bool,
) -> Vec<Value> {
    let find = |list: &[T], wanted: &str| list.iter().position(|row| id(row) == wanted);
    let kept = new.iter().filter_map(|row| {
        let before = find(old, id(row)).map(|i| fields(&old[i], false));
        change(subject, Some(id(row)), before, Some(fields(row, true)), |name, b, a| wider(id(row), name, b, a))
    });
    // A position that goes allows nothing any more; a member that goes loses its limits with its row.
    let gone = old.iter().filter(|row| find(new, id(row)).is_none()).filter_map(|row| {
        change(subject, Some(id(row)), Some(fields(row, false)), None, |name, b, a| subject == "member" && wider(id(row), name, b, a))
    });
    kept.chain(gone).collect()
}

/// Every difference between the stored organization and the one an import would store
/// (`OrgImportChange[]`), with `wider` on each field that allows more than before. Members say the
/// names of their position and department, which may be gone or new.
pub fn changes(old: &Draft, new: &Draft) -> Vec<Value> {
    let mut found: Vec<Value> =
        change("rules", None, Some(flat(&Wrapped { rules: old.rules })), Some(flat(&Wrapped { rules: new.rules })), allows_more)
            .into_iter()
            .collect();
    // A rule that is off now restricts nobody, and one that goes is marked itself.
    let outranks = old.rules.reviewer_outranks && new.rules.reviewer_outranks;
    let subtree = old.rules.subtree_dispatch && new.rules.subtree_dispatch;
    let position = |name: &str, before: &Value, after: &Value, added: bool| match (added, before.as_i64(), after.as_i64()) {
        (true, ..) => stands_out(name, after),
        (false, Some(before), Some(after)) if name == "rank" => rank_gives(before, after, outranks),
        _ => allows_more(name, before, after),
    };
    found.extend(rows(
        "position",
        (&old.positions, &new.positions),
        |p| &p.id,
        |p, _| position_fields(p),
        |id, name, before, after| position(name, before, after, !old.positions.iter().any(|p| p.id == id)),
    ));
    found.extend(rows("department", (&old.departments, &new.departments), |d| &d.id, |d, _| flat(d), |_, _, _, _| false));
    let member = |m: &Member, after: bool| {
        let org = if after { new } else { old };
        let mut fields = flat(m);
        let position = org.positions.iter().find(|p| Some(&p.id) == m.position_id.as_ref()).map(|p| &p.name);
        let department = org.departments.iter().find(|d| Some(&d.id) == m.department_id.as_ref()).map(|d| &d.name);
        fields["positionId"] = json!({ "id": m.position_id, "name": position });
        fields["departmentId"] = json!({ "id": m.department_id, "name": department });
        fields
    };
    let (above_old, above_new) = (superiors(old), superiors(new));
    let mut members = rows(
        "member",
        (&old.members, &new.members),
        |m| &m.agent_id,
        member,
        |id, name, before, after| match name {
            "positionId" => moves_up(old, new, id),
            "reportsTo" => subtree && !chain(&above_new, id).is_subset(&chain(&above_old, id)),
            _ => allows_more(name, before, after),
        },
    );
    // Compared by id, told by name.
    for field in members.iter_mut().flat_map(|m| m["fields"].as_array_mut().expect("a list")) {
        if field["field"] == "positionId" || field["field"] == "departmentId" {
            for side in ["before", "after"] {
                field[side] = field[side]["name"].take();
            }
        }
    }
    found.extend(members);
    found
}

#[derive(Serialize)]
struct Wrapped {
    rules: Rules,
}

/// Whether a rank that changes gives anybody more: a higher one (a smaller number) does, and while a
/// reviewer has to outrank those who worked (G2), so does a lower one, as more members outrank it.
fn rank_gives(before: i64, after: i64, outranks: bool) -> bool {
    after < before || (outranks && after != before)
}

/// Who each member reports to.
fn superiors(org: &Draft) -> HashMap<&str, &str> {
    org.members.iter().filter_map(|m| Some((m.agent_id.as_str(), m.reports_to.as_deref()?))).collect()
}

/// Everybody `id` is below, who as supervisor may send it tasks under G1. There is no circle: `Draft::check`.
fn chain<'a>(above: &HashMap<&'a str, &'a str>, id: &str) -> HashSet<&'a str> {
    let mut found = HashSet::new();
    let mut at = above.get(id);
    while let Some(to) = at.filter(|to| **to != USER_NODE) {
        if !found.insert(*to) {
            break;
        }
        at = above.get(to);
    }
    found
}

/// The position member `id` holds.
fn held<'a>(org: &'a Draft, id: &str) -> Option<&'a Position> {
    let held = org.members.iter().find(|m| m.agent_id == id)?.position_id.as_ref()?;
    org.positions.iter().find(|p| p.id == *held)
}

/// Whether member `id` gets more from its new position than from its old one: a permission or a higher
/// rank. Its salary is told apart (`pay::rows`). Without a position nothing is restricted and the rank
/// is the lowest, which matters only while G2 is on before and after.
pub(super) fn moves_up(old: &Draft, new: &Draft, id: &str) -> bool {
    let outranks = old.rules.reviewer_outranks && new.rules.reviewer_outranks;
    let (before, after) = (held(old, id), held(new, id));
    let rank = |position: Option<&Position>| position.map_or(LOWEST_RANK, |p| p.rank);
    let ranked = outranks || (before.is_some() && after.is_some());
    if ranked && rank_gives(rank(before), rank(after), outranks) {
        return true;
    }
    let Some(before) = before.map(position_fields) else { return false };
    let after = after.map(position_fields);
    let nothing = json!({
        "grants.canSupervise": true, "grants.canReview": true, "grants.canWrite": true, "grants.roles": ["design", "implement", "verify", "docs"],
        "grants.autoDispatch": true, "grants.advisable": true, "grants.mentionable": true, "grants.mcpDispatchable": true,
        "grants.recoveryPickable": true, "grants.writeScope": [], "grants.timeLimitSecs": null, "grants.maxTasksPerRun": null,
        "grants.maxAttempts": null, "grants.skills": null, "grants.mcpTools": null
    });
    let after = after.unwrap_or_else(|| nothing.as_object().cloned().unwrap_or_default());
    before.iter().any(|(name, value)| name.starts_with("grants.") && allows_more(name, value, &after[name]))
}
