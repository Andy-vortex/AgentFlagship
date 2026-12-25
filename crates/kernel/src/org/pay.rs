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
/// that is not among `rows`, or named twice, is refused: the user cannot have seen and ticked it.
pub fn settle(old: &Draft, file: Draft, accepted: &[Row]) -> Result<Draft, Problem> {
    let old = &rekeyed(old, &file);
    let known: HashSet<Row> = rows(old, &file).into_iter().map(|change| change.row).collect();
    let mut yes = HashSet::new();
    for (i, row) in accepted.iter().enumerate() {
        if !known.contains(row) || !yes.insert(row) {
            return Err(Problem {
                path: format!("acceptPay[{i}]"), message: "这一行的工资系数没有要改的，或者写了两遍".into()
            });
        }
    }
    let accepts = |subject, id: &str| yes.contains(&Row { subject, id: id.into() });
    let mut next = file.clone();
    for p in &mut next.positions {
        if !accepts(Subject::Position, &p.id) {
            p.pay_multiplier_pct = pct(old, Some(&p.id));
        }
    }
    for m in moves(old, &file) {
        if accepts(Subject::Member, m.agent_id) || pct(&next, m.to) == pct(old, m.from) {
            continue;
        }
        if let Some(held) = position(old, m.from).filter(|held| position(&next, Some(&held.id)).is_none()) {
            next.positions.push(held.clone());
        }
        let position_id = m.from.map(String::from);
        match next.members.iter_mut().find(|row| row.agent_id == m.agent_id) {
            Some(row) => row.position_id = position_id,
            None => next.members.push(Member {
                agent_id: m.agent_id.into(),
                position_id,
                department_id: None,
                reports_to: None,
                personal_duty: String::new(),
                limits: Limits::default(),
            }),
        }
    }
    // The file passed on its own, so this is about a position or member that stays beside it.
    next.check().map_err(|_| Problem {
        path: "acceptPay".into(),
        message: "没勾的成员要留在文件里没有的职位上，但那个职位和文件里的重名，或者加上它就超过数量上限了。勾上这些成员的工资系数，再导入"
            .into(),
    })?;
    Ok(next)
}
