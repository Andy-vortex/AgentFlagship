//! Read-only full conflict rescan after an `overwrite` attempt is aborted for conflicts.
//!
//! A look is never a write-back: none of its outcomes may ever emit `unfinished`, place
//! `look_id` in any stored or returned record, or describe write/create/temp-file actions
//! inside the user's folder.

use std::io;
use std::path::Path;

use serde_json::{Value, json};

use super::super::held::{look_disk_error, read_denied};
use super::super::mirror::out::Recorded;
use super::super::said;
use super::super::writeback::{Conflict, Outcome, Refusal, RefusalReason, WritebackError, Writer};
use super::{
    AGAIN, AS_BEFORE, AWAY, LISTED, Mine, Place, Plan, Stopped, already_there, every, failed, given_way, refusals, request, waiting,
};
use crate::logging;

fn is_look_dir_collision(refusal: &Refusal) -> bool {
    refusal.path.is_empty() && refusal.reason == RefusalReason::JournalIdExists
}

/// Read-only counterpart of `publish::held_up`: `look_only` only reads files in the user's folder,
/// so it only reports read denial or file-in-use (never rename/delete or folder-creation denial).
pub(super) fn look_held_up(root: &Path, busy: Vec<String>, code: Option<i32>) -> Value {
    let (denied_msg, denied_files, open, code) = read_denied(root, &busy, code, "处理好以后，再在恢复区点“写回文件夹”。");
    let open_names = every(&open);
    let close = if cfg!(windows) && code == Some(303) {
        format!("系统还没放开“{open_names}”，请稍后再在恢复区点“写回文件夹”。{}", said::sentence(code))
    } else {
        format!("“{open_names}”正被其他程序打开，请关掉后在恢复区点“写回文件夹”。{}", said::sentence(code))
    };
    if !denied_msg.is_empty() {
        let mut record = failed(if open.is_empty() { denied_msg } else { format!("{denied_msg}{close}") });
        record["denied"] = json!(denied_files.iter().take(LISTED).collect::<Vec<_>>());
        if !open.is_empty() {
            record["busy"] = json!(open.iter().take(LISTED).collect::<Vec<_>>());
        }
        return record;
    }
    let mut record = waiting("busy", format!("{AS_BEFORE}{close}"));
    record["busy"] = json!(open.iter().take(LISTED).collect::<Vec<_>>());
    record
}

fn finish_look(
    id: &str,
    look_id: &str,
    place: &Place,
    found: &[Conflict],
    refused_code: Option<i32>,
    outcome: Result<Outcome, WritebackError>,
) -> Result<Vec<Conflict>, Stopped> {
    let root = &place.project.root_path;
    match outcome {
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
            Err(given_way(place, id, look_held_up(root, busy, refused_code)))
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
                    Err(given_way(place, id, failed(format!("{}{AGAIN}", look_disk_error(None, error)))))
                }
                WritebackError::Io { error, at, .. } => {
                    let gone = error.kind() == io::ErrorKind::NotFound;
                    let stopped = given_way(place, id, failed(format!("{}{AGAIN}", look_disk_error(at.as_deref(), error))));
                    let again = gone && !stopped.theirs.has_to_be_seen();
                    Err(Stopped { again, ..stopped })
                }
                _ => Err(given_way(place, id, failed(AGAIN))),
            }
        }
    }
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
    let outcome = look_writer.look_only(&place.journal(), &plain_req);
    finish_look(id, &look_id, place, found, look_writer.refused(), outcome)
}

#[cfg(test)]
pub(crate) fn look_failure_record_for_test(root: &Path, base: &Path, id: &str, error: WritebackError) -> Value {
    let place = Place {
        project: super::super::registry::LocalProject {
            id: "look-test".into(),
            root_path: root.to_path_buf(),
            root_identity: None,
            mirror_path: "mirror".into(),
            consent_at: 1,
            consent_text_hash: String::new(),
            ignore_user: Vec::new(),
            limits: Value::Null,
            last_sync_sha: None,
            last_sync_at: None,
            status: super::super::registry::Status::Ready,
            status_detail: String::new(),
            created_at: 1,
            updated_at: 1,
        },
        base: base.to_path_buf(),
    };
    let look_id = format!("{id}-look");
    match finish_look(id, &look_id, &place, &[], None, Err(error)) {
        Ok(cs) => panic!("expected Err(Stopped), got Ok({cs:?})"),
        Err(stopped) => stopped.record,
    }
}
