//! Read-only full conflict rescan after an `overwrite` attempt is aborted for conflicts.
//!
//! A look is never a write-back: none of its outcomes may ever emit `unfinished` or place
//! `look_id` in any stored or returned record.

use std::io;

use serde_json::json;

use super::super::held::disk_error;
use super::super::mirror::out::Recorded;
use super::super::writeback::{Conflict, Outcome, Refusal, RefusalReason, WritebackError, Writer};
use super::{AGAIN, AWAY, Mine, Place, Plan, Stopped, already_there, failed, given_way, held_up, refusals, request};
use crate::logging;

fn is_look_dir_collision(refusal: &Refusal) -> bool {
    refusal.path.is_empty() && matches!(&refusal.reason, RefusalReason::BadRequest(msg) if msg == "journal id already exists")
}

/// When an `overwrite` attempt is aborted for conflicts, recompute the full conflict list as if
/// no decisions (`mine` / `keep_mine`) had been supplied, via [`Writer::look_only`] (the same Step 1
/// check as [`Writer::apply`], without writing to the user's folder).
pub(super) fn full_conflicts(
    id: &str,
    place: &Place,
    plan: &Plan,
    found: &[Conflict],
    look_writer: &Writer,
) -> Result<Vec<Conflict>, Stopped> {
    if plan.mine.is_empty() && plan.keep_mine.is_empty() {
        return Ok(found.to_vec());
    }
    let root = &place.project.root_path;
    let plain_changes: Vec<Recorded> = plan.all_changes.iter().filter(|c| !already_there(root, c)).cloned().collect();
    let plain_plan = Plan {
        changes: plain_changes,
        all_changes: Vec::new(),
        contents: plan.contents.clone(),
        folders_before: plan.folders_before.clone(),
        folders_after: plan.folders_after.clone(),
        mine: Mine::new(),
        keep_mine: Vec::new(),
    };
    let look_id = format!("{id}-look");
    let plain_req = request(&look_id, place, &plain_plan);
    match look_writer.look_only(&place.journal(), &plain_req) {
        Ok(Outcome::Conflicts(rescanned)) if !rescanned.is_empty() => Ok(rescanned),
        Ok(Outcome::Conflicts(_) | Outcome::Applied(_)) => {
            logging::warn("LOCAL", "重看时已无冲突，沿用拒绝时的名单", json!({ "project": place.project.id, "id": id }));
            Ok(found.to_vec())
        }
        Ok(Outcome::Refused(refused)) if refused.iter().any(|r| r.reason == RefusalReason::Elsewhere) => {
            Err(Stopped::at(failed(format!("{AWAY}。放回去以后，{AGAIN}"))))
        }
        Ok(Outcome::Refused(refused)) => {
            let real: Vec<Refusal> = refused.into_iter().filter(|r| !is_look_dir_collision(r)).collect();
            if real.is_empty() {
                logging::warn("LOCAL", "重看临时目录仍在，稍后再试", json!({ "project": place.project.id, "id": look_id }));
                Err(given_way(place, id, failed(AGAIN)))
            } else {
                Err(Stopped::at(refusals(&real)))
            }
        }
        Ok(Outcome::Busy { busy, not_restored }) if not_restored.is_empty() => {
            Err(given_way(place, id, held_up(root, busy, look_writer.refused())))
        }
        Ok(Outcome::Busy { .. }) => Err(given_way(place, id, failed(AGAIN))),
        Err(WritebackError::Unfinished { conflicts: rescanned, .. }) if !rescanned.is_empty() => {
            logging::warn("LOCAL", "重看后临时目录没清掉，沿用重看名单", json!({ "project": place.project.id, "id": look_id }));
            Ok(rescanned)
        }
        Err(error) => {
            logging::error("LOCAL", "重看冲突出错", json!({ "project": place.project.id, "id": look_id, "error": format!("{error:?}") }));
            match error {
                WritebackError::Unfinished { error: Some(error), .. } => {
                    let files: Vec<String> = plain_req.changes.iter().map(|c| c.path.clone()).collect();
                    Err(given_way(place, id, failed(format!("{}{AGAIN}", disk_error(root, &files, None, error)))))
                }
                WritebackError::Io { error, at, .. } => {
                    let files: Vec<String> = plain_req.changes.iter().map(|c| c.path.clone()).collect();
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    let stopped = given_way(place, id, failed(format!("{}{AGAIN}", disk_error(root, &files, at.as_deref(), error))));
                    let again = gone && !stopped.theirs.has_to_be_seen();
                    Err(Stopped { again, ..stopped })
                }
                _ => Err(given_way(place, id, failed(AGAIN))),
            }
        }
    }
}
