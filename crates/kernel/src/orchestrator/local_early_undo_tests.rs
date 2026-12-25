//! Clicks that come while a run ends: its result is stored as written, so the undo is offered, but the end
//! is not over yet. Such an undo is carried out and stays on the run, whatever the end stores after it.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::git_run::{Base, RunIntegration};
use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::{Fixture, git};
use super::wrap_up::{At, Pause};
use super::{batch_review, delivery, finish, recovery_ops, runs};
use crate::local::work;

/// Who starts the write-back: the end of a run the user approved, or their click in the recovery list.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Plan,
    Click,
}

const WAYS: [By; 2] = [By::Plan, By::Click];

impl Fixture {
    /// The end of a run on what `three` wrote, as `finish::finish` has it from the write-back on. Without
    /// `passed` its review turned it down.
    async fn ends(&self, passed: bool) -> JoinHandle<()> {
        self.card("plan_a", json!({})).await;
        self.approve("plan_a").await.unwrap();
        let (live, _) = self.state.orchestrator.registry().run(RUN).unwrap();
        let state = self.state.clone();
        tokio::spawn(async move {
            let mut run = live.lock().await;
            let begun = run.integration.clone().unwrap();
            let candidate = begun.execution_path.clone();
            three(&candidate);
            git(&candidate, &["add", "-A"]).await;
            git(&candidate, &["commit", "-q", "-m", "成员"]).await;
            let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
            let stored = state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap();
            let of = |key: &str| stored[key].as_str().unwrap().to_string();
            let base = Base {
                workspace: of("workspace"),
                repository: of("repository"),
                original_branch: of("originalBranch"),
                original_sha: of("originalSha"),
            };
            let integration = Arc::new(RunIntegration::reconnect(&base, &candidate, &begun.candidate_branch, &sha).await.unwrap());
            run.integration = Some(integration.clone());
            run.candidate_sha = sha.clone();
            run.evidence.insert("userApproved".into(), json!(true));
            run.evidence.insert("review".into(), json!({"sha": sha, "passed": passed, "checks": [], "reasons": ["说明"]}));
            let (phase, result) = if passed {
                run.evidence.insert("publishIntent".into(), json!(sha));
                batch_review::write_back(&state, &mut run, &integration).await
            } else {
                ("NEEDS_REWORK", "没有通过".into())
            };
            let ended = finish::Ended { phase, result, reviewed: true, keep: phase != "PUBLISHED" };
            finish::report(&state, &mut run, &[], &sha, false, ended).await;
        })
    }

    fn pause(&self, at: At) -> Arc<Pause> {
        let pause = Arc::new(Pause { at, reached: Notify::new(), go: Notify::new() });
        *self.state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(pause.clone());
        pause
    }

    /// Starts a write-back and stops the end of its run at `at`. With the receipt of then.
    async fn offered(self: &Arc<Self>, by: By, at: At) -> (JoinHandle<()>, Arc<Pause>, Value) {
        let pause = self.pause(at);
        let end = match by {
            By::Plan => self.ends(true).await,
            By::Click => {
                self.delivered(three).await;
                let f = self.clone();
                tokio::spawn(async move { f.click("publish").await.map(|_| ()).unwrap() })
            }
        };
        pause.reached.notified().await;
        let run = self.run(RUN).await.unwrap();
        // By a click the end is recorded before the candidate goes.
        assert_eq!(run["settled"] == true, (by, at) == (By::Click, At::PutAway), "{by:?} {at:?}: {run}");
        let seen = delivery::live(&run).await;
        assert_eq!(seen["writeBack"]["undoAvailable"], true, "{by:?} {at:?}: {seen}");
        (end, pause, seen)
    }

    async fn undo_seen(&self, seen: &Value) -> Result<Value, String> {
        let input = json!({"revision": seen["revision"], "writeBackId": seen["writeBack"]["id"]});
        recovery_ops::undo_write_back(&self.state, &self.session, RUN, &input).await
    }

    async fn is_undone(&self, label: &str) {
        let run = self.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], &run["settled"]), (&json!("PUBLISHED"), &json!(true)), "{label}: {run}");
        assert_eq!(run["writeBack"]["undo"]["state"], "undone", "{label}: the run forgot the undo: {run}");
        assert_eq!(delivery::live(&run).await["writeBack"]["undoAvailable"], false, "{label}");
        // As before the next dispatch: a commit the undo could not make in the copy is made up for here.
        let hold = work::hold(&self.state, run["workspaceKey"].as_str().unwrap()).await.unwrap().unwrap();
        hold.sync(&self.state).await.unwrap();
        assert_eq!(read(self.mirror.join("说明.txt")), "第一版\r\n", "{label}: the next run would not start from the folder");
    }
}

async fn over(f: Arc<Fixture>) {
    Arc::into_inner(f).unwrap().finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_clicked_before_the_end_of_the_run_is_recorded_waits_and_is_kept() {
    for by in WAYS {
        let f = Arc::new(Fixture::new(&format!("wu1-early-{by:?}")).await);
        let before = contents(&f.user);
        let (end, pause, seen) = f.offered(by, At::Stored).await;
        let written = contents(&f.user);
        assert_ne!(written, before);
        let (g, shown) = (f.clone(), seen.clone());
        let undo = tokio::spawn(async move { g.undo_seen(&shown).await });
        // Until it waits for the end of the run, or did not.
        while !undo.is_finished() && f.state.orchestrator.registry().wrap_ups.asked(RUN) < 2 {
            tokio::task::yield_now().await;
        }
        assert!(!undo.is_finished(), "{by:?}: did not wait: {:?}", undo.await);
        assert_eq!(contents(&f.user), written, "{by:?}: undone before the end was recorded");
        pause.go.notify_one();
        end.await.unwrap();
        let told = undo.await.unwrap().unwrap_or_else(|e| panic!("{by:?}: {e}"));
        assert_eq!((&told["duplicate"], &told["writeBack"]["undo"]["state"]), (&json!(false), &json!("undone")), "{by:?}: {told}");
        assert_eq!(contents(&f.user), before, "{by:?}");
        f.is_undone(&format!("{by:?}")).await;
        assert_eq!(f.undo_seen(&seen).await.unwrap()["duplicate"], true, "{by:?}");
        over(f).await;
    }
}

// The rest of the end may take long, so nothing waits for it, and it must not store the run as it was
// before the undo.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_while_the_candidate_is_put_away_is_not_forgotten_by_the_end_of_the_run() {
    for by in WAYS {
        let f = Arc::new(Fixture::new(&format!("wu1-amid-{by:?}")).await);
        let before = contents(&f.user);
        let (end, pause, seen) = f.offered(by, At::PutAway).await;
        let told = f.undo_seen(&seen).await.unwrap_or_else(|e| panic!("{by:?}: {e}"));
        assert_eq!(told["writeBack"]["undo"]["state"], "undone", "{by:?}: {told}");
        assert_eq!(contents(&f.user), before, "{by:?}");
        pause.go.notify_one();
        end.await.unwrap();
        assert_eq!(contents(&f.user), before, "{by:?}");
        f.is_undone(&format!("{by:?}")).await;
        let run = f.run(RUN).await.unwrap();
        assert_eq!(run["writeBack"]["undo"], told["writeBack"]["undo"], "{by:?}");
        assert!(!PathBuf::from(run["candidatePath"].as_str().unwrap()).exists(), "{by:?}: the candidate was left");
        over(f).await;
    }
}

// The kernel stops after the undo and before the end of the run is over: the next start ends the run, and
// neither writes the result a second time nor offers it.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_between_the_undo_and_the_end_of_the_run_leaves_it_undone() {
    let f = Arc::new(Fixture::new("wu1-stopped").await);
    let before = contents(&f.user);
    let (end, pause, seen) = f.offered(By::Plan, At::PutAway).await;
    f.undo_seen(&seen).await.unwrap();
    end.abort();
    assert!(end.await.unwrap_err().is_cancelled());
    drop(pause);
    f.restart().await;
    assert_eq!(contents(&f.user), before);
    f.is_undone("restarted").await;
    assert_eq!(f.undo_seen(&seen).await.unwrap()["duplicate"], true);
    Arc::into_inner(f).unwrap().end().await;
}

// Not only undos: a run that was turned down is ended by the user while its candidate is put away, and
// that fails, which is told on the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_user_ends_while_its_candidate_is_put_away_stays_ended() {
    let f = Arc::new(Fixture::new("wu1-ended").await);
    let before = contents(&f.user);
    let pause = f.pause(At::PutAway);
    let end = f.ends(false).await;
    pause.reached.notified().await;
    let candidate = PathBuf::from(f.run(RUN).await.unwrap()["candidatePath"].as_str().unwrap());
    std::fs::write(candidate.join("挡路.txt"), "x").unwrap();
    // The click also waits for the run's own lock, once it is stored.
    let g = f.clone();
    let click = tokio::spawn(async move { g.click("end").await.map(|_| ()).unwrap() });
    while !click.is_finished() && f.run(RUN).await.unwrap()["phase"] == "NEEDS_REWORK" {
        tokio::task::yield_now().await;
    }
    pause.go.notify_one();
    end.await.unwrap();
    click.await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert!(f.said("候选工作树仍保留").await, "the candidate was put away after all");
    assert_eq!((&run["phase"], &run["summary"]), (&json!("ENDED"), &json!("已结束，保留原现场")), "{run}");
    assert_eq!(contents(&f.user), before);
    std::fs::remove_file(candidate.join("挡路.txt")).unwrap();
    Arc::into_inner(f).unwrap().end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_undos_at_once_are_one() {
    let f = Arc::new(Fixture::new("wu1-twice").await);
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let turns = &f.state.orchestrator.registry().wrap_ups;
    let turn = turns.turn(RUN).await;
    let clicks = [0, 1].map(|_| {
        let g = f.clone();
        tokio::spawn(async move { g.undo().await.unwrap() })
    });
    while turns.asked(RUN) < 3 && !clicks.iter().any(|click| click.is_finished()) {
        tokio::task::yield_now().await;
    }
    drop(turn);
    let mut told = Vec::new();
    for click in clicks {
        told.push(click.await.unwrap());
    }
    told.sort_by_key(|answer| answer["duplicate"] == true);
    assert_eq!((&told[0]["duplicate"], &told[1]["duplicate"]), (&json!(false), &json!(true)), "{told:?}");
    assert_eq!(told[0]["writeBack"], told[1]["writeBack"]);
    assert_eq!(contents(&f.user), before);
    over(f).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_waited_too_long_says_so_and_touches_nothing() {
    let f = Arc::new(Fixture::new("wu1-patience").await);
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let written = contents(&f.user);
    let turns = &f.state.orchestrator.registry().wrap_ups;
    let turn = turns.turn(RUN).await;
    *turns.patience.lock().unwrap() = Some(std::time::Duration::from_millis(50));
    let refused = f.undo().await.unwrap_err();
    assert!(refused.contains("还在收尾") && refused.contains("没有动你的文件夹") && refused.contains("再撤销一次"), "{refused}");
    assert_eq!(contents(&f.user), written);
    assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["writeBack"]["undoAvailable"], true);
    drop(turn);
    *turns.patience.lock().unwrap() = None;
    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    over(f).await;
}

// What a window shows that was drawn before the run was stored for the last time: nothing tells it.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_offered_before_the_end_of_the_run_counts_after_it() {
    for by in WAYS {
        let f = Arc::new(Fixture::new(&format!("wu1-late-{by:?}")).await);
        let before = contents(&f.user);
        let (end, pause, seen) = f.offered(by, At::Stored).await;
        pause.go.notify_one();
        end.await.unwrap();
        let run = f.run(RUN).await.unwrap();
        assert!(run["revision"].as_i64() > seen["revision"].as_i64(), "{by:?}: stored no more: {run}");
        let told = f.undo_seen(&seen).await.unwrap_or_else(|e| panic!("{by:?}: {e}"));
        assert_eq!(told["duplicate"], false, "{by:?}: {told}");
        assert_eq!(contents(&f.user), before, "{by:?}");
        f.is_undone(&format!("{by:?}")).await;
        over(f).await;
    }
}

// The same button on what is not shown any more, or was never: nothing is touched.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_of_another_state_than_was_shown_is_refused() {
    let f = Arc::new(Fixture::new("wu1-stale").await);
    f.delivered(three).await;
    let waiting = f.run(RUN).await.unwrap();
    f.click("publish").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    let written = contents(&f.user);
    let seen = |revision: &Value| json!({"revision": revision, "writeBack": {"id": run["writeBack"]["id"]}});
    let later = json!(run["revision"].as_i64().unwrap() + 1);
    for revision in [&waiting["revision"], &later, &json!(null), &json!("1")] {
        let refused = f.undo_seen(&seen(revision)).await.unwrap_err();
        assert!(refused.contains("状态已变化"), "{revision}: {refused}");
    }
    assert_eq!(contents(&f.user), written);

    // An undo that came to nothing says so on the run: what was shown before that is out of date.
    std::fs::write(f.user.join("说明.txt"), "用户\n").unwrap();
    std::fs::write(f.user.join("别的.txt"), "用户\n").unwrap();
    std::fs::write(f.user.join("新/里/页.txt"), "用户\n").unwrap();
    let refused = f.undo_seen(&seen(&run["revision"])).await.unwrap_err();
    assert!(refused.contains("后来都改过"), "{refused}");
    let refused = f.undo_seen(&seen(&run["revision"])).await.unwrap_err();
    assert!(refused.contains("状态已变化"), "{refused}");
    assert_eq!(read(f.user.join("说明.txt")), "用户\n");
    over(f).await;
}

// A run stored by an earlier version does not say since when it shows its write-back.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_from_an_earlier_version_can_be_undone_as_shown() {
    let f = Arc::new(Fixture::new("wu1-legacy").await);
    let before = contents(&f.user);
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let old = f
        .state
        .db
        .call(|conn| {
            let mut run = runs::get_run(conn, RUN)?.unwrap();
            run.as_object_mut().unwrap().remove("undoFrom").expect("the field has another name");
            crate::repo::write_setting(conn, &format!("orchestration_run:{RUN}"), &run)?;
            Ok(run)
        })
        .await
        .unwrap();
    let seen = |by: i64| json!({"revision": old["revision"].as_i64().unwrap() + by, "writeBack": {"id": old["writeBack"]["id"]}});
    assert!(f.undo_seen(&seen(-1)).await.unwrap_err().contains("状态已变化"));
    // Stored again by this version: still the write-back that was shown.
    let again = old.clone();
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &again)).await.unwrap();
    f.undo_seen(&seen(0)).await.unwrap();
    assert_eq!(contents(&f.user), before);
    over(f).await;
}
