//! One member, one id. The rest of the kernel finds a member however its id is spelled (`Claude`, `CLAUDE`),
//! so an arrangement for `Qwen` is one for `qwen`. A write is stored under the id the member list has, and what
//! was stored otherwise before (or by hand) is read as that member's: otherwise it would limit nobody.
//!
//! Two members there really are can differ in case alone (an API member may be given any id). They are never
//! taken for one, and neither can be told from the other everywhere: while limits hold, both may do nothing
//! ([`twins`]), and the page names them.

use std::collections::HashSet;

use rusqlite::Connection;
use serde::Serialize;

use super::duty_block::clean;
use super::model::{self, Draft, Limits, Member, USER_NODE};
use super::store::Org;
use crate::cli::BUILTIN_CLIS;

/// `OrgRenamedMember`: an id of a write that was stored under the member's own.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

/// Whether both name one member: they differ in case or in the blanks around them at most.
pub fn same(a: &str, b: &str) -> bool {
    a == b || a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Whether the row restricts its member at all.
pub fn restricts(member: &Member) -> bool {
    member.position_id.is_some() || member.reports_to.is_some() || member.limits != Limits::default()
}

/// Those of `known` whose id is another one's too, or is but for case, in the order of the list.
pub fn twins_among<'a>(known: &[&'a str]) -> Vec<&'a str> {
    known.iter().filter(|id| known.iter().filter(|other| same(other, id)).count() > 1).copied().collect()
}

/// The ids of all members there are now, those the user added last.
fn everybody(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut added = conn.prepare("SELECT id FROM custom_agents ORDER BY created_at, id")?;
    let added = added.query_map([], |r| r.get(0))?;
    BUILTIN_CLIS.iter().map(|cli| Ok(cli.id.to_string())).chain(added).collect()
}

/// [`twins_among`] all members there are now.
pub fn twins(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let known = everybody(conn)?;
    let known: Vec<&str> = known.iter().map(String::as_str).collect();
    Ok(twins_among(&known).into_iter().map(str::to_string).collect())
}

/// The member there is already whose id `id` is but for case.
pub fn alike(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    Ok(everybody(conn)?.into_iter().find(|known| same(known, id)))
}

/// Whether `id` could be either of two members.
pub fn is_twin<T: AsRef<str>>(twins: &[T], id: &str) -> bool {
    twins.iter().any(|twin| same(twin.as_ref(), id))
}

/// Of the rows that name the member `id`, the one that counts: one that restricts it before one that does not,
/// then the one with its own spelling. A write leaves one row at most. One of `twins` has the row with its own
/// spelling and no other: that may be the other one's.
pub fn row<'a, T: AsRef<str>>(members: &'a [Member], id: &str, twins: &[T]) -> Option<&'a Member> {
    if is_twin(twins, id) {
        return members.iter().find(|m| m.agent_id == id);
    }
    members.iter().filter(|m| same(&m.agent_id, id)).min_by_key(|m| (!restricts(m), m.agent_id != id))
}

/// The id under which the row that counts for `id` is stored, for a question about one member alone.
pub fn stored_id(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT agent_id, position_id, reports_to, limits_json FROM org_members")?;
    let members = stmt.query_map([], |r| {
        // Limits nobody can read are limits.
        let limits = serde_json::from_str(&r.get::<_, String>(3)?);
        let limits = limits.unwrap_or(Limits { max_tasks_per_run: Some(0), ..Limits::default() });
        let (agent_id, position_id, reports_to) = (r.get(0)?, r.get(1)?, r.get(2)?);
        Ok(Member { agent_id, position_id, department_id: None, reports_to, personal_duty: String::new(), limits })
    })?;
    let members: Vec<Member> = members.collect::<Result<_, _>>()?;
    Ok(row(&members, id, &twins(conn)?).map(|m| m.agent_id.clone()))
}

/// The id of the one member of `known` that `id` means; `None` when it is spelled like that already, or
/// names nobody, or could be more than one.
fn own<'a>(known: &[&'a str], id: &str) -> Option<&'a str> {
    if id == USER_NODE || known.contains(&id) {
        return None;
    }
    let mut like = known.iter().filter(|k| same(k, id));
    like.next().filter(|_| like.next().is_none()).copied()
}

/// Gives each row, and whom it reports to, the id `known` has for it. What was changed, each once. Two rows of
/// one member stay two: the check of a write refuses them.
pub fn recognize(members: &mut [Member], known: &[&str]) -> Vec<Renamed> {
    let mut renamed = Vec::new();
    for id in members.iter_mut().flat_map(|m| [Some(&mut m.agent_id), m.reports_to.as_mut()]).flatten() {
        if let Some(to) = own(known, id) {
            let one = Renamed { from: std::mem::replace(id, to.into()), to: to.into() };
            if !renamed.contains(&one) {
                renamed.push(one);
            }
        }
    }
    renamed
}

/// `members` as a write would have left them: under their own ids, one row each ([`row`]), in order; each with
/// the id its row is stored under. Nothing is written.
fn own_rows(members: &[Member], known: &[&str]) -> Vec<(Member, String)> {
    let (mut taken, twins) = (HashSet::new(), twins_among(known));
    let mut rows = Vec::new();
    for member in members {
        let id = own(known, &member.agent_id).unwrap_or(&member.agent_id);
        if taken.insert(id) {
            // Somebody nobody knows keeps every row.
            let counts = if known.contains(&id) { row(members, id, &twins).unwrap_or(member) } else { member };
            rows.push((Member { agent_id: id.into(), ..counts.clone() }, counts.agent_id.clone()));
        }
    }
    rows.sort_by(|(a, _), (b, _)| a.agent_id.cmp(&b.agent_id));
    rows
}

/// The stored `draft` as if it had been written under the members' own ids.
pub fn settled(draft: &Draft, known: &[&str]) -> Draft {
    let mut members: Vec<Member> = own_rows(&draft.members, known).into_iter().map(|(member, _)| member).collect();
    recognize(&mut members, known);
    Draft { members, ..draft.clone() }
}

/// The same with the rows' times.
pub fn settled_org(org: Org, known: &[&str]) -> Org {
    let times = own_rows(&org.draft.members, known).into_iter().map(|(member, stored)| (member.agent_id, org.member_times[&stored]));
    let member_times = times.collect();
    Org { draft: settled(&org.draft, known), member_times, ..org }
}

/// What the user should know of rows that were stored otherwise before a write put them right: which row of a
/// member counts and what becomes of the rest, and that its salary now goes by the same row. One sentence for
/// each member, with its id. Nothing is put right by reading.
pub fn old_rows(stored: &Draft, known: &[&str]) -> Vec<(String, String)> {
    let twins = twins_among(known);
    let held = |m: &Member| stored.positions.iter().find(|p| Some(&p.id) == m.position_id.as_ref());
    let holds = |m: &Member| match (held(m), &m.position_id) {
        (Some(position), _) => format!("职位“{}”", clean(&position.name, model::POSITION_NAME.1)),
        (None, None) => "没有职位".to_string(),
        (None, Some(_)) => "职位找不到了".to_string(),
    };
    let mut told = Vec::new();
    for id in known.iter().filter(|id| !is_twin(&twins, id)) {
        let rows: Vec<&Member> = stored.members.iter().filter(|m| same(&m.agent_id, id)).collect();
        let Some(counts) = row(&stored.members, id, &twins).filter(|m| rows.len() > 1 || m.agent_id != *id) else { continue };
        let mut text = if rows.len() > 1 {
            let others = rows.iter().filter(|m| m.agent_id != counts.agent_id);
            let others: Vec<String> = others.map(|m| format!("“{}”（{}）", m.agent_id, holds(m))).collect();
            format!(
                "成员“{id}”在以前存的数据里有 {} 行，写法只差大小写或空格。认的是“{}”那一行（{}）：先认有限制的，都有限制就认写法和他的编号一样的。另外的{}现在不算数，也没有删；等你下次在这里保存或导入时才会去掉，只留认的那一行。",
                rows.len(),
                counts.agent_id,
                holds(counts),
                others.join("、")
            )
        } else {
            format!(
                "成员“{id}”在以前存的数据里写成“{}”（{}），现在按他本人算；下次保存时会改成他自己的编号。",
                counts.agent_id,
                holds(counts)
            )
        };
        // Salaries used to look for the exact spelling alone.
        let (now, before) = (held(counts), rows.iter().find(|m| m.agent_id == *id).and_then(|m| held(m)));
        let (now, before) = (now.map_or(100, |p| p.pay_multiplier_pct), before.map_or(100, |p| p.pay_multiplier_pct));
        if now != before {
            text.push_str(&format!("小世界的工资也改按这一行算：以前按 {before}% 发，从这一版起按 {now}% 发；已经发过的不改。"));
        }
        told.push((id.to_string(), text));
    }
    told
}
