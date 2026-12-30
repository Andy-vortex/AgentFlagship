//! A session says that it is being planned only as long as it is: whatever ends a planning (a card, an answer, the
//! user, an error, a caller that went away), its last one puts the session back where it stands without it.

use rusqlite::Connection;
use serde_json::Value;

use super::finish::{at_rest, progress_of, working};
use super::plans::emit;
use super::store;
use crate::error::ApiResult;
use crate::server::Shared;
use crate::{logging, repo};

/// A planning of a session, from before it says so until it is over.
pub(super) struct UnderWay {
    state: Shared,
    session: String,
    counted: bool,
}

impl UnderWay {
    pub(super) fn begin(state: &Shared, session: &str) -> UnderWay {
        state.orchestrator.count_planning(session, true);
        UnderWay { state: state.clone(), session: session.into(), counted: true }
    }

    pub(super) async fn over(mut self) {
        self.counted = false;
        self.state.orchestrator.count_planning(&self.session, false);
        put_back(self.state.clone(), std::mem::take(&mut self.session)).await;
    }
}

/// Its caller went away in the middle.
impl Drop for UnderWay {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        self.state.orchestrator.count_planning(&self.session, false);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(put_back(self.state.clone(), std::mem::take(&mut self.session)));
        }
    }
}

/// Nothing when the planning has set the session's state itself, or another one is under way: that one says so
/// only after it is counted, so it is not overlooked in the job.
async fn put_back(state: Shared, session: String) {
    if state.orchestrator.shutting_down() {
        return;
    }
    let (st, sid) = (state.clone(), session.clone());
    let put = state.db.call(move |conn| {
        let planning = repo::get_session(conn, &sid)?.is_some_and(|s| s["planStatus"] == "PLANNING");
        if !planning || st.orchestrator.is_planning(&sid) {
            return Ok(None);
        }
        let (status, progress) = without_planning(&st, conn, &sid)?;
        store::set_status(conn, &sid, status, progress)
    });
    match put.await {
        Ok(Some(session)) => emit(&state, "SESSION_UPDATED", "session", session),
        Ok(None) => {}
        Err(e) => logging::warn("PLAN", "规划已结束，会话还停在规划中", serde_json::json!({"sessionId": session, "error": e.message})),
    }
}

/// Where a session stands by its runs and cards alone.
pub(super) fn without_planning(state: &Shared, conn: &Connection, session: &str) -> ApiResult<(&'static str, Option<f64>)> {
    if let Some(run) = working(state, conn, session)? {
        return Ok(("EXECUTING", Some(progress_of(conn, &run.thread_ids())?)));
    }
    without_work(conn, session)
}

/// Where a session stands by its stored runs and cards alone, when nothing is working for it in memory.
pub(super) fn without_work(conn: &Connection, session: &str) -> ApiResult<(&'static str, Option<f64>)> {
    if let Some(waits) = store::session_waits_for(conn, session)? {
        return Ok((waits, None));
    }
    let last = repo::list_managed_runs(conn, Some(session))?.into_iter().next().unwrap_or(Value::Null);
    let threads: Vec<String> = last["threadIds"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
    let success = ["PUBLISHED", "NO_CHANGES"].contains(&last["phase"].as_str().unwrap_or_default());
    let (progress, status) = at_rest(conn, &threads, success)?;
    Ok((status, Some(progress)))
}
