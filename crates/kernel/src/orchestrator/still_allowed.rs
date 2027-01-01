//! Whether a verified result may still go into the user's project, asked again as the last thing before it
//! does. A review ends with that question too, but between it and the first file there may be a wait without
//! a limit: for the project's lock, or for the database. What the user took back meanwhile counts.
//!
//! Three ways lead into a project, and each asks for what it rests on:
//! - the end of a run by itself: the grants, and the position of the member who reviewed and delivered
//!   ([`Leave::refused`], [`Leave::refused_local`]);
//! - the user's own click (`publish` / `overwrite`): the grants and the approved plan, never a position
//!   ([`refused_click`]). Positions bind members, not the user;
//! - a start that ends what was already written in full: nothing. What stopped halfway asks for the grants
//!   and the approved plan ([`check_journal_policy`]), and pauses without touching user files if revoked or
//!   unreadable.
//!
//! What cannot be read is no leave, and is told as that, not as something taken back.

use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::git_run::{Answers, GIT_TIME_LIMIT};
use super::managed::Run;
use super::{batch_review, position_limits, recovery, store};
use crate::consent::{self, CommandSet};
use crate::error::{ApiError, ApiResult};
use crate::logging;
use crate::server::Shared;

pub(crate) const TAKEN_BACK: &str = "CHECK_PERMISSION";
pub(crate) const UNREADABLE: &str = "INSUFFICIENT_EVIDENCE";

/// Why a result may not go into the project now.
#[derive(Debug, Clone, PartialEq)]
pub struct NotAllowed {
    /// The run's `blockReason`.
    pub reason: &'static str,
    /// For the user: what is in the way, and what to do about it.
    pub why: String,
}

/// What the verdict on a run rested on. A run without checks never gets one (`review_candidate`).
#[derive(Default, Clone)]
pub(super) struct Leave {
    pub workspace_key: String,
    pub checks: Vec<String>,
    pub commands: Option<CommandSet>,
    /// The run is Claude's, whose CLI may review only when the user lets it: whether they did when the plan was
    /// approved.
    pub claude: Option<bool>,
    /// The name of the member who reviews.
    pub reviewer: String,
    /// The result is kept for the user's click when it may not go into the project: nobody has to begin again.
    pub kept: bool,
}

/// A grant that is gone: what, and what the user can do.
struct Gone(String, &'static str);

fn checks_gone(needed: &[String], now: &Value, key: &str) -> Option<Gone> {
    let granted = batch_review::checks_of(now, key);
    let gone: Vec<String> = needed.iter().filter(|c| !granted.contains(c)).map(|c| format!("“{c}”")).collect();
    let what = || format!("当前工作区对检查{}的自动验证批准已经撤掉了。", gone.join("、"));
    (!gone.is_empty()).then(|| Gone(what(), "在「调度策略」的“自动验证批准”里重新勾上"))
}

fn claude_gone(now: &Value, key: &str) -> Option<Gone> {
    let gone = || Gone("当前工作区已经不允许 Claude CLI 主控复核了。".into(), "在「调度策略」里重新允许");
    (now["cliReviewByWorkspace"][key] != true).then(gone)
}

fn unreadable(error: &ApiError, again: &str) -> NotAllowed {
    logging::error("REVIEW", "核对不了授权", json!({"error": error.message}));
    NotAllowed { reason: UNREADABLE, why: format!("授权的记录现在读不出来，没法核对。{again}") }
}

impl Leave {
    /// The same without the leave to review, which is asked for once there is a verdict; before that nothing is kept.
    pub fn to_check(&self) -> Leave {
        Leave { claude: None, kept: false, ..self.clone() }
    }

    fn gone(&self, conn: &Connection) -> ApiResult<Option<Gone>> {
        let (now, key) = (store::read_policy_whole(conn)?, self.workspace_key.as_str());
        if let Some(gone) = checks_gone(&self.checks, &now, key) {
            return Ok(Some(gone));
        }
        if let Some(set) = &self.commands
            && !consent::is_approved(conn, &set.workspace_key, &set.source, &set.commands)?
        {
            return Ok(Some(Gone("检查要运行的工作区命令已经不再允许了。".into(), "在「调度策略」的“工作区命令”里重新允许")));
        }
        Ok(match self.claude {
            None => None,
            Some(true) => claude_gone(&now, key),
            Some(false) => Some(Gone("这一轮批准的时候没有允许 Claude CLI 主控复核。".into(), "在「调度策略」里允许")),
        })
    }

    /// Whether a grant is gone, or cannot be read.
    pub async fn grant_refused(&self, state: &Shared) -> Option<NotAllowed> {
        let leave = self.clone();
        let (then, later) = if self.kept { ("。", "") } else { ("，再重新发起。", "请稍后重新发起。") };
        match state.db.call(move |conn| leave.gone(conn)).await {
            Ok(None) => None,
            Ok(Some(Gone(what, fix))) => Some(NotAllowed { reason: TAKEN_BACK, why: format!("{what}请先{fix}{then}") }),
            Err(e) => Some(unreadable(&e, later)),
        }
    }

    /// For the end of `run` by itself on Git: the grants, then the position of its reviewer.
    /// (Delivery write-scope is checked under the merge lock via `position_limits::before_merge`.)
    pub async fn refused(&self, state: &Shared, run: &Run) -> Option<NotAllowed> {
        if let Some(refused) = self.grant_refused(state).await {
            return Some(refused);
        }
        batch_review::org_refusal(state, run, &self.reviewer).await.map(|(reason, why)| NotAllowed { reason, why })
    }

    /// For the end of `run` by itself on a local folder, called under the project lock: the grants,
    /// the reviewer's position, and the delivery write-scope (`position_limits::before_merge`).
    pub async fn refused_local(&self, state: &Shared, run: &Run, candidate_path: PathBuf) -> Option<NotAllowed> {
        if let Some(refused) = self.refused(state, run).await {
            return Some(refused);
        }
        match position_limits::before_merge(state, run, candidate_path, Answers::of_one_check(GIT_TIME_LIMIT)).await {
            Ok(()) => None,
            Err(why) => Some(NotAllowed { reason: position_limits::SCOPE_REFUSED, why }),
        }
    }
}

/// For the user's own click on "merge", "write back" or "overwrite" for the stored `run`.
/// `again`: how to go on, once what is in the way is not any more. Never asks positions.
pub(super) async fn refused_click(state: &Shared, run: &Value, again: &str) -> Option<NotAllowed> {
    let of = run.clone();
    let asked = state
        .db
        .call(move |conn| {
            if let Err(why) = recovery::approved(conn, &of)? {
                return Ok(Some((format!("{why}。"), None)));
            }
            let now = store::read_policy_whole(conn)?;
            if recovery::policy_stands(&of, &now).is_ok() {
                return Ok(None);
            }
            let key = of["workspaceKey"].as_str().unwrap_or_default();
            let claude = || (of["policy"]["cliReviewByWorkspace"][key] == true).then(|| claude_gone(&now, key)).flatten();
            let gone = checks_gone(&batch_review::checks_of(&of["policy"], key), &now, key).or_else(claude);
            let other = || Gone("调度策略的设置和批准这个方案时不一样了。".into(), "改回原来的设置");
            let Gone(what, fix) = gone.unwrap_or_else(other);
            Ok(Some((what, Some(fix))))
        })
        .await;
    match asked {
        Ok(None) => None,
        Ok(Some((what, Some(fix)))) => Some(NotAllowed { reason: TAKEN_BACK, why: format!("{what}请先{fix}。{again}") }),
        // Nothing brings the approval back.
        Ok(Some((what, None))) => Some(NotAllowed { reason: TAKEN_BACK, why: format!("{what}可以结束这一轮，重新派工。") }),
        Err(e) => Some(unreadable(&e, again)),
    }
}

/// What `local::settle` should do with an open half-written journal of a run that was not cancelled or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JournalPolicy {
    /// Approval and grants still hold: carry the half-written write-back forward.
    Forward,
    /// Approval no longer matches the stored plan: roll back to before the write-back.
    Rollback,
    /// Grants were revoked or could not be read: leave user files and journal untouched.
    Pause { why: String, unreadable: bool },
}

/// Checks whether a half-written write-back may be carried forward during settle/restart.
/// Never asks positions; distinguishes revoked grants from unreadable DB/policy.
pub(crate) fn check_journal_policy(conn: &Connection, run: &Value) -> JournalPolicy {
    match recovery::approved(conn, run) {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => return JournalPolicy::Rollback,
        Err(e) => {
            logging::error("LOCAL", "重启核对方案时读不出来", json!({"error": e.message}));
            return JournalPolicy::Pause { why: "审批记录现在读不出来，没法核对".into(), unreadable: true };
        }
    }
    let now = match store::read_policy_whole(conn) {
        Ok(now) => now,
        Err(e) => {
            logging::error("LOCAL", "重启核对授权时读不出来", json!({"error": e.message}));
            return JournalPolicy::Pause { why: "授权的记录现在读不出来，没法核对".into(), unreadable: true };
        }
    };
    if recovery::policy_stands(run, &now).is_ok() {
        return JournalPolicy::Forward;
    }
    let key = run["workspaceKey"].as_str().unwrap_or_default();
    let claude = || (run["policy"]["cliReviewByWorkspace"][key] == true).then(|| claude_gone(&now, key)).flatten();
    let gone = checks_gone(&batch_review::checks_of(&run["policy"], key), &now, key).or_else(claude);
    let why = match gone {
        Some(Gone(what, _)) => what,
        None => "调度策略的设置和批准这个方案时不一样了。".into(),
    };
    JournalPolicy::Pause { why, unreadable: false }
}

/// Deterministic test seam: fires right after the project/candidate lock is acquired and right before
/// the under-lock re-check runs, so tests never race wall-clock time or sleep.
#[cfg(test)]
pub(crate) mod hook {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    use rusqlite::Connection;

    use crate::server::Shared;

    type Action = Box<dyn FnOnce(&mut Connection) + Send>;

    static HOOKS: LazyLock<Mutex<HashMap<String, Action>>> = LazyLock::new(Default::default);
    static SCOPE_HOOKS: LazyLock<Mutex<HashMap<String, Action>>> = LazyLock::new(Default::default);

    pub(crate) fn before_ask(workspace_key: &str, run_id: &str, action: impl FnOnce(&mut Connection) + Send + 'static) {
        let key = format!("{workspace_key}::{run_id}");
        HOOKS.lock().unwrap_or_else(|p| p.into_inner()).insert(key, Box::new(action));
    }

    pub(crate) async fn fire(state: &Shared, workspace_key: &str, run_id: &str) -> bool {
        let key = format!("{workspace_key}::{run_id}");
        let action = HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        let Some(action) = action else { return false };
        let _ = state
            .db
            .call(move |conn| {
                action(conn);
                Ok(())
            })
            .await;
        true
    }

    /// Fires after both `leave.refused` re-checks have passed and right before the under-lock
    /// `position_limits::before_merge` check runs inside `merge_in_checked`.
    pub(crate) fn before_scope(workspace_key: &str, run_id: &str, action: impl FnOnce(&mut Connection) + Send + 'static) {
        let key = format!("{workspace_key}::{run_id}");
        SCOPE_HOOKS.lock().unwrap_or_else(|p| p.into_inner()).insert(key, Box::new(action));
    }

    pub(crate) async fn fire_scope(state: &Shared, workspace_key: &str, run_id: &str) -> bool {
        let key = format!("{workspace_key}::{run_id}");
        let action = SCOPE_HOOKS.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        let Some(action) = action else { return false };
        let _ = state
            .db
            .call(move |conn| {
                action(conn);
                Ok(())
            })
            .await;
        true
    }
}
