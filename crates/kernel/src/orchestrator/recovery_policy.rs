//! Whether what a run was approved with still stands: the grants it relied on, and the routing.

use std::path::Path;

use rusqlite::Connection;
use serde_json::Value;

use super::runs;
use crate::local::publish;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

/// Why the run's saved policy/grants could not be confirmed: distinguishes an unreadable database/JSON
/// from revoked grants or changed routing without inspecting message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyError {
    Unreadable(String),
    Revoked(String),
}

impl PolicyError {
    pub(crate) fn message(&self) -> &str {
        match self {
            PolicyError::Unreadable(m) | PolicyError::Revoked(m) => m,
        }
    }
}

/// Truthful `writeBack.message` for a half-written local run when [`check_policy`] failed.
pub(crate) fn paused_half_for_policy(err: &PolicyError) -> String {
    match err {
        PolicyError::Unreadable(why) => publish::paused_half(why, true),
        PolicyError::Revoked(why) => publish::paused_half(&format!("{why}。"), false),
    }
}

/// `assertPolicy`: grants the approval relied on must still stand, and the routing must be the same.
pub(crate) fn check_policy(conn: &Connection, run: &Value) -> Result<(), PolicyError> {
    let current = super::store::read_policy_whole(conn).map_err(|e| PolicyError::Unreadable(e.message))?;
    policy_stands(run, &current).map_err(PolicyError::Revoked)
}

/// `assertPolicy`: grants the approval relied on must still stand, and the routing must be the same.
pub fn assert_policy(conn: &Connection, run: &Value) -> Result<(), String> {
    check_policy(conn, run).map_err(|e| e.message().to_string())
}

/// [`assert_policy`] for the recording of a result that is there. One that is in the user's own folder is not
/// asked about: they had agreed to it when it was begun, and a grant taken back since takes no file back. Asked,
/// it could never be told as written. Uses the same `publish::in_the_folder` check as `local::publish::land`
/// (which requires `writeBack.undo` to be null).
#[cfg(test)]
pub fn assert_policy_of_landed(conn: &Connection, run: &Value) -> Result<(), String> {
    if publish::in_the_folder(run, |_| false) { Ok(()) } else { assert_policy(conn, run) }
}

/// [`assert_policy_of_landed`] that also checks whether a local write-back journal was carried out
/// on disk (written to disk before DB recorded `state == "written"`), matching `local::publish::land`.
pub fn assert_policy_of_landed_at(data_dir: &Path, conn: &Connection, run: &Value) -> Result<(), String> {
    let carried_out = |id: &str| {
        !id.is_empty()
            && crate::local::registry::find(conn, Path::new(s(run, "workspaceKey")))
                .ok()
                .flatten()
                .is_some_and(|project| publish::is_carried_out(data_dir, &project, id))
    };
    if publish::in_the_folder(run, carried_out) { Ok(()) } else { assert_policy(conn, run) }
}

/// [`assert_policy`] against `current`.
pub fn policy_stands(run: &Value, current: &Value) -> Result<(), String> {
    let policy = &run["policy"];
    let key = s(run, "workspaceKey");
    let granted = arr(&current["approvedVerificationChecksByWorkspace"][key]);
    if !policy.is_object()
        || key.is_empty()
        || arr(&policy["approvedVerificationChecksByWorkspace"][key]).iter().any(|c| !granted.contains(c))
        || (runs::truthy(&policy["cliReviewByWorkspace"][key]) && !runs::truthy(&current["cliReviewByWorkspace"][key]))
    {
        return Err("原验证或复核授权已撤销，请重新审批".into());
    }
    for field in [
        "enabled",
        "fallbackToCheapForWorkers",
        "preferFreeForWorkers",
        "workerCliOnly",
        "manualFallback",
        "supervisorPreferredModel",
        "workerDispatchPreface",
        "maxTokensPerModel",
        "exhaustedThresholdPercent",
    ] {
        if policy[field] != current[field] {
            return Err("路由策略已变化，请重新审批".into());
        }
    }
    Ok(())
}
