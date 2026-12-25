//! A member at work without a run around it, for the tests of what is said to it (control.rs, say.rs).

use std::sync::Arc;

use serde_json::{Value, json};

use super::worker::Runtime;
use crate::server::Shared;

/// A thread of a stored session with this status, and what is broadcast from now on.
pub(super) async fn stored_thread(state: &Shared, tag: &str, status: &str) -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    let tid = format!("t-{tag}-{}", crate::util::uuid_prefix(8));
    let (id, status, ws) = (tid.clone(), status.to_string(), state.workspace.clone());
    let session = crate::repo::NewSession {
        title: Some("s".into()),
        workspace_path: Some(ws.clone()),
        supervisor_agent_id: None,
        require_plan_approval: None,
    };
    let store = move |conn: &mut rusqlite::Connection| {
        let session = crate::repo::create_session(conn, session, &ws, "claude")?;
        let thread =
            json!({"id": id, "sessionId": session["id"], "agentId": "claude", "agentName": "Claude", "title": "t", "status": status});
        crate::orchestrator::runs::create_thread(conn, &thread)?;
        Ok(())
    };
    state.db.call(store).await.unwrap();
    (tid, state.hub.tap_for_test())
}

pub(super) fn working(state: &Shared, tid: &str) -> Arc<Runtime> {
    let rt = Arc::new(Runtime::test_runtime(tid, "s1"));
    state.orchestrator.registry().runtimes.lock().unwrap().insert(tid.into(), rt.clone());
    rt
}

pub(super) fn node(tid: &str, script: &str) -> crate::pty::PtySpec {
    crate::pty::PtySpec::new(tid, "s1", "node", vec!["-e".into(), script.into()], std::env::temp_dir())
}
