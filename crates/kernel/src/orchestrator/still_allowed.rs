//! Whether a verified result may still go into the user's project, asked again as the last thing before it
//! does. A review ends with that question too, but between it and the first file there may be a wait without
//! a limit: for the project's lock, or for the database. What the user took back meanwhile counts.
//!
//! Three ways lead into a project, and each asks for what it rests on:
//! - the end of a run by itself: the grants, and the position of the member who reviewed ([`Leave::refused`]);
//! - the user's own click: the grants and the approved plan, never a position ([`refused_click`]). Positions
//!   bind members, not the user;
//! - a start that ends what was begun: nothing. The user had agreed to it when it began.
//!
//! What cannot be read is no leave, and is told as that, not as something taken back.

use serde_json::{Value, json};

use super::managed::Run;
use super::{batch_review, recovery, store};
use crate::consent::{self, CommandSet};
use crate::error::{ApiError, ApiResult};
use crate::logging;
use crate::server::Shared;

const TAKEN_BACK: &str = "CHECK_PERMISSION";
const UNREADABLE: &str = "INSUFFICIENT_EVIDENCE";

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
    /// The same without the leave to review, which is asked for once there is a verdict.
    pub fn to_check(&self) -> Leave {
        Leave { claude: None, ..self.clone() }
    }

    fn gone(&self, conn: &rusqlite::Connection) -> ApiResult<Option<Gone>> {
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
        match state.db.call(move |conn| leave.gone(conn)).await {
            Ok(None) => None,
            Ok(Some(Gone(what, fix))) => Some(NotAllowed { reason: TAKEN_BACK, why: format!("{what}请先{fix}，再重新发起。") }),
            Err(e) => Some(unreadable(&e, "请稍后重新发起。")),
        }
    }

    /// For the end of `run` by itself: the grants, then the position of its reviewer.
    pub async fn refused(&self, state: &Shared, run: &Run) -> Option<NotAllowed> {
        if let Some(refused) = self.grant_refused(state).await {
            return Some(refused);
        }
        batch_review::org_refusal(state, run, &self.reviewer).await.map(|(reason, why)| NotAllowed { reason, why })
    }
}

/// For the user's own click on "merge" or "write back" for the stored `run`. `again`: how to go on, once what is
/// in the way is not any more.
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
