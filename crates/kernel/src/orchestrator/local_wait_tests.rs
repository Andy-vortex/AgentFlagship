//! A run on a local folder that waits for its user: the internal copy stays where the run began, and
//! a run whose storing failed does not count as one that works.

use std::sync::Arc;

use serde_json::{Value, json};

use super::git_run::RunIntegration;
use super::local_run_tests::Fixture;
use super::managed::TaskState;
use super::{finish, recovery, recovery_ops, runs};
use crate::local::work;

impl Fixture {
    /// The dispatched run of `plan`, no longer worked on, stored with these fields. Returns its candidate.
    pub(crate) async fn leave(&self, plan: &str, more: Value) -> Arc<RunIntegration> {
        let id = format!("run_{plan}");
        let mut run = self.run(&id).await.unwrap();
        for (k, v) in more.as_object().unwrap() {
            run[k] = v.clone();
        }
        let rid = id.clone();
        self.state.db.call(move |conn| runs::save_run(conn, &rid, &run)).await.unwrap();
        let (live, ctl) = self.state.orchestrator.registry().run(&id).unwrap();
        ctl.reported();
        self.state.orchestrator.registry().remove(&id);
        live.lock().await.integration.clone().unwrap()
    }
}

async fn plan_two(f: &Fixture, plan: &str) -> Result<(), String> {
    std::fs::write(f.user.join("别的.txt"), format!("{plan} 前又改了\n")).unwrap();
    f.card(plan, json!({})).await;
    f.approve(plan).await
}

// Waiting to be merged, waiting to go on after a restart, turned down by the review: each keeps
// `main` where it is until the user ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_waits_for_the_user_keeps_the_copy_where_it_is() {
    let failed = json!({"sha": "x", "passed": false, "checks": [], "reasons": ["不行"]});
    for (label, fields) in [
        ("merge", json!({"phase": "REVIEWED", "settled": true})),
        ("restart", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING"})),
        ("rework", json!({"phase": "NEEDS_REWORK", "settled": true, "review": failed})),
    ] {
        let f = Fixture::new(&format!("l6-wait-{label}")).await;
        f.card("plan_a", json!({})).await;
        f.approve("plan_a").await.unwrap();
        let head = f.head().await;
        let candidate = f.leave("plan_a", fields).await;
        let refused = plan_two(&f, "plan_b").await.unwrap_err();
        assert!(refused.contains("等你决定") && refused.contains("改说明"), "{label}: {refused}");
        assert_eq!(f.head().await, head, "{label}: main moved");
        let folder = f.user.to_string_lossy().into_owned();
        let project = work::find(&f.state, &folder).await.unwrap().unwrap();
        let refresh = work::claim(&f.state, &project, false).await.unwrap_err();
        assert!(refresh.message.contains("等你决定"), "{label}: {}", refresh.message);
        // Left under its other name by a kernel that was killed: only the user's click gives it its own back.
        let copy = f.mirror.parent().unwrap().to_path_buf();
        let going = copy.with_file_name(format!("{}.deleting", project.id));
        std::fs::rename(&copy, &going).unwrap();
        std::fs::write(copy.with_file_name("leftovers.json"), json!({"moved": [project.id]}).to_string()).unwrap();
        let held = work::hold(&f.state, &folder).await.err().unwrap();
        assert!(held.contains(".deleting") && held.contains("重新读取文件夹"), "{label}: {held}");
        assert!(work::claim_unasked(&f.state, &project).await.is_err());
        assert!(going.exists() && !copy.exists(), "{label}: renamed for work the user did not ask for");
        let refresh = work::claim(&f.state, &project, false).await.unwrap_err();
        assert!(refresh.message.contains("等你决定") && copy.exists() && !going.exists(), "{label}: {}", refresh.message);
        // Shown, so that the user can end it.
        let sid = f.session.clone();
        let (session, all) = f
            .state
            .db
            .call(move |conn| Ok((crate::repo::get_session(conn, &sid)?.unwrap(), crate::repo::list_managed_runs(conn, Some(&sid))?)))
            .await
            .unwrap();
        let shown = recovery::previews(&f.state, &session, &all).await.unwrap();
        assert_eq!(shown.len(), 1, "{label}");
        assert!(shown[0]["actions"].as_array().unwrap().contains(&json!("end")), "{label}: {}", shown[0]);
        let request =
            json!({"action": "end", "revision": shown[0]["revision"], "expectedSha": shown[0]["expectedSha"], "idempotencyKey": "k"});
        recovery_ops::confirm(&f.state, &f.session, "run_plan_a", &request).await.unwrap();
        f.approve("plan_b").await.unwrap_or_else(|e| panic!("{label}: still held: {e}"));
        assert_ne!(f.head().await, head, "{label}");
        candidate.close(false).await.unwrap();
        f.end().await;
    }
}

// The result could not be stored: the run no longer works, and the folder is free before a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_could_not_be_stored_does_not_hold_the_folder() {
    let f = Fixture::new("l6-unstored").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (run, ctl) = f.state.orchestrator.registry().run("run_plan_a").unwrap();
    {
        let mut run = run.lock().await;
        run.states.insert("t1".into(), TaskState::Failed);
    }
    f.state.db.call(|conn| Ok(conn.execute_batch(
        "CREATE TRIGGER no_feedback BEFORE INSERT ON messages WHEN NEW.type = 'EXECUTION_FEEDBACK' BEGIN SELECT RAISE(ABORT, 'full'); END;")?))
        .await
        .unwrap();
    finish::finish(&f.state, run).await;
    assert!(ctl.feedback.load(std::sync::atomic::Ordering::SeqCst), "the run still counts as working");
    f.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER no_feedback")?)).await.unwrap();
    plan_two(&f, "plan_b").await.unwrap();
    f.end().await;
}

// Registered, but its tasks could not be stored: nothing runs, so nothing holds the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_could_not_be_stored_is_not_left_registered() {
    let f = Fixture::new("l6-unstarted").await;
    f.card("plan_a", json!({})).await;
    f.state
        .db
        .call(|conn| {
            Ok(conn.execute_batch("CREATE TRIGGER no_thread BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'full'); END;")?)
        })
        .await
        .unwrap();
    f.approve("plan_a").await.unwrap_err();
    assert!(f.state.orchestrator.registry().run("run_plan_a").is_none(), "left registered");
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "INTERRUPTED");
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let held = work::claim(&f.state, &project, true).await;
    assert!(held.is_ok(), "the folder counts as being worked on: {:?}", held.err().map(|e| e.message));
    f.end().await;
}
