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

/// So long a test waits for what does not come when the code is wrong; no test is about this time.
pub(crate) const HANGS: std::time::Duration = std::time::Duration::from_secs(60);

/// The input of a process that takes nothing: whoever writes waits until `release` is used. After [`HANGS`] the write
/// fails, so that a test that waits for it ends.
pub(crate) struct StuckInput {
    begun: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    written: Arc<std::sync::Mutex<Vec<u8>>>,
}

pub(crate) struct Stuck {
    begun: Option<std::sync::mpsc::Receiver<()>>,
    pub release: std::sync::mpsc::Sender<()>,
    pub written: Arc<std::sync::Mutex<Vec<u8>>>,
    /// The real one, kept open: a member whose input is closed may leave by itself.
    _input: Option<Box<dyn std::io::Write + Send>>,
}

impl Stuck {
    /// In place of the input of terminal `id`.
    pub(crate) fn put(pty: &crate::pty::PtyManager, id: &str) -> Stuck {
        let (begun, has_begun) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let written = Arc::<std::sync::Mutex<Vec<u8>>>::default();
        let _input = pty.take_input_for_test(id);
        pty.give_input_for_test(id, Some(Box::new(StuckInput { begun, release: released, written: written.clone() })));
        Stuck { begun: Some(has_begun), release, written, _input }
    }

    /// Returns once somebody has begun to write.
    pub(crate) async fn begun(&mut self) {
        let begun = self.begun.take().expect("asked once");
        assert!(tokio::task::spawn_blocking(move || begun.recv_timeout(HANGS).is_ok()).await.unwrap(), "nobody writes");
    }
}

impl std::io::Write for StuckInput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.begun.send(());
        self.release.recv_timeout(HANGS).map_err(std::io::Error::other)?;
        self.written.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
