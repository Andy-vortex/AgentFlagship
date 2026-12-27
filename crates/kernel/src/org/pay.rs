//! Whose salary multiplier a write may change. A stored position keeps its own unless the user said yes
//! to that row, whichever way the write comes: `PUT /api/org` names the rows with what they were and
//! become (`confirmed`), an import names them after its check (`rows`, `settle`).
//!
//! A stored position is the one of the same id. One whose id is gone is the new one of its name, if
//! there is one (`rekeyed`): deleting a position and adding it again changes no salary unseen.
//!
//! An import: each multiplier it would change is listed on its own by the check, and only
//! those the user accepted by name change: the import names their rows, and every other row keeps
//! the multiplier it has now, whatever the file says, while the rest of the file is stored.
//!
//! A position has its multiplier as a field. A member has that of its position, so it can only keep
//! it by not moving: unless accepted, a move to another multiplier leaves the member where it is, on
//! a position the file does not have too if need be. New positions and members start at the usual one.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::model::{self, Draft, Limits, Member, Position, Problem};
use super::transfer;

/// `ORG_LIMITS.payMultiplierPct.default`: of a new position, and of a member without a position.
pub const USUAL_PCT: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Subject {
    Position,
    Member,
}

/// `OrgPayRow`: one row the user accepts or not.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub subject: Subject,
    pub id: String,
}

fn position<'a>(org: &'a Draft, id: Option<&str>) -> Option<&'a Position> {
    org.positions.iter().find(|p| Some(p.id.as_str()) == id)
}

/// The multiplier of position `id`: the usual one for none, and for one that `org` does not have.
fn pct(org: &Draft, id: Option<&str>) -> i64 {
    position(org, id).map_or(USUAL_PCT, |p| p.pay_multiplier_pct)
}

/// `old` with the ids `new` uses: a position that is gone by its id but came back as a new one of the
/// same name has the new id here, also for its members. Everything below compares by id after this.
fn rekeyed(old: &Draft, new: &Draft) -> Draft {
    let added: Vec<&Position> = new.positions.iter().filter(|p| position(old, Some(&p.id)).is_none()).collect();
    let again: HashMap<String, String> = old
        .positions
        .iter()
        .filter(|p| position(new, Some(&p.id)).is_none())
        .filter_map(|p| added.iter().find(|n| model::same_name(&n.name, &p.name)).map(|n| (p.id.clone(), n.id.clone())))
        .collect();
    let mut old = old.clone();
    let ids = old.positions.iter_mut().map(|p| &mut p.id).chain(old.members.iter_mut().filter_map(|m| m.position_id.as_mut()));
    for id in ids {
        if let Some(new) = again.get(id) {
            id.clone_from(new);
        }
    }
    old
}

/// `OrgPayConfirmation`: a stored position whose multiplier the user agreed to change, from what they
/// saw to what they want. `position_id` is the id in the request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Confirmation {
    pub position_id: String,
    pub from: i64,
    pub to: i64,
}

/// The guard of `PUT /api/org`: `said` must be exactly the stored positions whose multiplier `new`
/// changes, each with the multiplier stored now and the one it gets. Otherwise the refusal lists them
/// as they really are (`OrgPayDifference`). A position that is new may have any multiplier.
pub fn confirmed(old: &Draft, new: &Draft, said: &[Confirmation]) -> Result<(), Vec<Value>> {
    let old = rekeyed(old, new);
    let real: Vec<(&Position, i64)> = new
        .positions
        .iter()
        .filter_map(|p| position(&old, Some(&p.id)).map(|now| (p, now.pay_multiplier_pct)))
        .filter(|(p, stored)| p.pay_multiplier_pct != *stored)
        .collect();
    let covered = |(p, stored): &(&Position, i64)| {
        said.iter().any(|row| row.position_id == p.id && row.from == *stored && row.to == p.pay_multiplier_pct)
    };
    if said.len() == real.len() && real.iter().all(covered) {
        return Ok(());
    }
    Err(real
        .iter()
        .map(|(p, stored)| json!({ "positionId": p.id, "name": p.name, "stored": stored, "requested": p.pay_multiplier_pct }))
        .collect())
}

/// A member whose position is another one in the file. No row is the same as no position.
struct Move<'a> {
    agent_id: &'a str,
    change: &'static str,
    from: Option<&'a str>,
    to: Option<&'a str>,
}

fn moves<'a>(old: &'a Draft, file: &'a Draft) -> Vec<Move<'a>> {
    let find = |org: &'a Draft, id: &str| org.members.iter().find(|m| m.agent_id == id);
    let kept = file.members.iter().map(|m| (find(old, &m.agent_id), Some(m)));
    let gone = old.members.iter().filter(|m| find(file, &m.agent_id).is_none()).map(|m| (Some(m), None));
    let held = |m: Option<&'a Member>| m.and_then(|m| m.position_id.as_deref());
    kept.chain(gone)
        .map(|(before, after)| Move {
            agent_id: &before.or(after).expect("one of them").agent_id,
            change: match (before, after) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "changed",
            },
            from: held(before),
            to: held(after),
        })
        .filter(|m| m.from != m.to)
        .collect()
}

/// A row with its `OrgPayChange` for the check's answer.
pub struct Change {
    pub row: Row,
    pub json: Value,
}

/// Every row whose multiplier importing `file` can change. A member is among them also when only the
/// answer about its new position decides whether it does.
pub fn rows(stored: &Draft, file: &Draft) -> Vec<Change> {
    let old = &rekeyed(stored, file);
    let leaving: HashSet<&str> = moves(old, file).iter().map(|m| m.agent_id).collect();
    let positions = file.positions.iter().filter_map(|p| {
        let before = pct(old, Some(&p.id));
        let now = position(old, Some(&p.id));
        let change = if now.is_some() { "changed" } else { "added" };
        let holders = old.members.iter().filter(|m| m.position_id.as_ref() == Some(&p.id)).map(|m| m.agent_id.as_str());
        let (leave, stay): (Vec<&str>, Vec<&str>) = holders.partition(|id| leaving.contains(id));
        (before != p.pay_multiplier_pct).then(|| Change {
            row: Row { subject: Subject::Position, id: p.id.clone() },
            json: json!({
                "subject": "position", "change": change, "id": p.id, "name": p.name, "before": before, "after": p.pay_multiplier_pct,
                "nowName": now.map(|p| &p.name), "stay": stay, "leave": leave
            }),
        })
    });
    let members = moves(old, file).into_iter().filter_map(|m| {
        let (before, after) = (pct(old, m.from), pct(file, m.to));
        // The other one is what the new position pays unless its own row is accepted.
        (after != before || pct(old, m.to) != before).then(|| {
            let place = |org: &Draft, id| position(org, id).map(|p| json!({ "id": p.id, "name": p.name }));
            Change {
                row: Row { subject: Subject::Member, id: m.agent_id.into() },
                json: json!({
                    "subject": "member", "change": m.change, "id": m.agent_id, "before": before, "after": after,
                    "from": place(old, m.from), "to": place(file, m.to), "wider": transfer::moves_up(stored, file, m.agent_id)
                }),
            }
        })
    });
    positions.chain(members).collect()
}

/// `changes` without what `rows` tell: the multiplier of a position, the new position of a member.
pub fn take_out(mut changes: Vec<Value>, rows: &[Change]) -> Vec<Value> {
    let told: HashSet<(&str, &str)> = rows
        .iter()
        .map(|Change { row, .. }| (if row.subject == Subject::Position { "position" } else { "member" }, row.id.as_str()))
        .collect();
    changes.retain_mut(|change| {
        let row = (change["subject"].as_str().unwrap_or_default(), change["id"].as_str().unwrap_or_default());
        if !told.contains(&row) {
            return true;
        }
        let name = if row.0 == "position" { "payMultiplierPct" } else { "positionId" };
        let fields = change["fields"].as_array_mut().expect("a list");
        fields.retain(|field| field["field"] != name);
        !fields.is_empty()
    });
    changes
}

/// What importing `file` stores when only the rows in `accepted` may change their multiplier. A row
/// that is not among `rows`, or named twice, is refused: the user cannot have seen and ticked it. A
/// refusal has every reason; `name` is what the tool of a member is called.
pub fn settle(old: &Draft, file: Draft, accepted: &[Row], name: &dyn Fn(&str) -> String) -> Result<Draft, Vec<Problem>> {
    let old = &rekeyed(old, &file);
    let known: HashSet<Row> = rows(old, &file).into_iter().map(|change| change.row).collect();
    let mut yes = HashSet::new();
    let mut unknown = Vec::new();
    for (i, row) in accepted.iter().enumerate() {
        let why = match (known.contains(row), yes.insert(row)) {
            (false, _) => "没有要改的",
            (true, false) => "写了两遍",
            _ => continue,
        };
        let member = |org: &Draft| org.members.iter().any(|m| m.agent_id == row.id);
        let what = match row.subject {
            Subject::Position => position(&file, Some(&row.id)).or(position(old, Some(&row.id))).map(|p| format!("职位「{}」", p.name)),
            Subject::Member => (member(old) || member(&file)).then(|| format!("成员 {}", name(&row.id))),
        };
        let message = match what {
            Some(what) => format!("勾选的第 {} 行，{what}：工资系数{why}", i + 1),
            None => format!("勾选的第 {} 行不是组织架构或文件里的职位或成员", i + 1),
        };
        let members = if row.subject == Subject::Member { about(&[&row.id], name) } else { Vec::new() };
        unknown.push(Problem { path: format!("acceptPay[{i}]"), message, members });
    }
    if !unknown.is_empty() {
        return Err(unknown);
    }
    let accepts = |subject, id: &str| yes.contains(&Row { subject, id: id.into() });
    let mut next = file.clone();
    for p in &mut next.positions {
        if !accepts(Subject::Position, &p.id) {
            p.pay_multiplier_pct = pct(old, Some(&p.id));
        }
    }
    // The positions and the members the file does not have, kept for those who do not move.
    let mut kept: Vec<(&Position, Vec<&str>)> = Vec::new();
    let mut back: Vec<&str> = Vec::new();
    for m in moves(old, &file) {
        if accepts(Subject::Member, m.agent_id) || pct(&next, m.to) == pct(old, m.from) {
            continue;
        }
        if let Some(held) = position(old, m.from).filter(|held| position(&file, Some(&held.id)).is_none()) {
            match kept.iter_mut().find(|(p, _)| p.id == held.id) {
                Some((_, holders)) => holders.push(m.agent_id),
                None => {
                    kept.push((held, vec![m.agent_id]));
                    next.positions.push(held.clone());
                }
            }
        }
        let position_id = m.from.map(String::from);
        match next.members.iter_mut().find(|row| row.agent_id == m.agent_id) {
            Some(row) => row.position_id = position_id,
            None => {
                back.push(m.agent_id);
                next.members.push(Member {
                    agent_id: m.agent_id.into(),
                    position_id,
                    department_id: None,
                    reports_to: None,
                    personal_duty: String::new(),
                    limits: Limits::default(),
                });
            }
        }
    }
    let crowded = crowded(&file, &kept, &back, name);
    if !crowded.is_empty() {
        return Err(crowded);
    }
    next.check_all()?;
    Ok(next)
}

/// `Problem::members` for these ids.
fn about(ids: &[&str], name: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    ids.iter().map(|id| ((*id).to_owned(), name(id))).collect()
}

/// Why what stays beside the file does not fit, by name: which members were not ticked, which position
/// they stay on, and what is in the way. The file passed on its own, so this is all there can be.
fn crowded(file: &Draft, kept: &[(&Position, Vec<&str>)], back: &[&str], name: &dyn Fn(&str) -> String) -> Vec<Problem> {
    let names = |ids: &[&str]| ids.iter().map(|id| name(id)).collect::<Vec<_>>().join("、");
    let mut found: Vec<(String, Vec<&str>)> = Vec::new();
    for (held, holders) in kept {
        if file.positions.iter().any(|p| model::same_name(&p.name, &held.name)) {
            let (who, position) = (names(holders), &held.name);
            let message = format!(
                "成员 {who} 的工资系数没勾，要留在现在的职位「{position}」上，但文件里另有一个职位也叫「{position}」，重名了。勾上 {who} 的工资系数，再导入"
            );
            found.push((message, holders.clone()));
        }
    }
    let positions = file.positions.len() + kept.len();
    if positions > model::POSITIONS.1 {
        let list: Vec<String> = kept.iter().map(|(held, holders)| format!("「{}」（{}）", held.name, names(holders))).collect();
        let message = format!(
            "文件里有 {} 个职位，没勾工资系数的成员还要留住 {} 个：{}。加起来 {positions} 个，最多 {} 个。至少让其中 {} 个不用留：把括号里的成员都勾上，再导入",
            file.positions.len(),
            kept.len(),
            list.join("、"),
            model::POSITIONS.1,
            positions - model::POSITIONS.1
        );
        found.push((message, kept.iter().flat_map(|(_, holders)| holders.iter().copied()).collect()));
    }
    let members = file.members.len() + back.len();
    if members > model::MEMBERS_MAX {
        let message = format!(
            "文件里有 {} 位成员，另有 {} 位文件里没有、工资系数又没勾，要留在现在的职位上：{}。加起来 {members} 位，最多 {} 位。至少勾上其中 {} 位，再导入",
            file.members.len(),
            back.len(),
            names(back),
            model::MEMBERS_MAX,
            members - model::MEMBERS_MAX
        );
        found.push((message, back.to_vec()));
    }
    found.into_iter().map(|(message, who)| Problem { path: "acceptPay".into(), message, members: about(&who, name) }).collect()
}
