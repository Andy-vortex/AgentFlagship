//! One member, one id. The rest of the kernel finds a member however its id is spelled (`Claude`, `CLAUDE`),
//! so an arrangement for `Qwen` is one for `qwen`. A write is stored under the id the member list has, and what
//! was stored otherwise before (or by hand) is read as that member's: otherwise it would limit nobody.

use std::collections::HashSet;

use serde::Serialize;

use super::model::{Draft, Limits, Member, USER_NODE};
use super::store::Org;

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

/// Of the rows that name the member `id`, the one that counts: one that restricts it before one that does not,
/// then the one with its own spelling. A write leaves one row at most.
pub fn row<'a>(members: &'a [Member], id: &str) -> Option<&'a Member> {
    members.iter().filter(|m| same(&m.agent_id, id)).min_by_key(|m| (!restricts(m), m.agent_id != id))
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
    let mut taken = HashSet::new();
    let mut rows = Vec::new();
    for member in members {
        let id = own(known, &member.agent_id).unwrap_or(&member.agent_id);
        if taken.insert(id) {
            // Somebody nobody knows keeps every row.
            let counts = if known.contains(&id) { row(members, id).unwrap_or(member) } else { member };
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
