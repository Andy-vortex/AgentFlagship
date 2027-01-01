//! Independent adversarial acceptance tests for ACCR6B2 (Q1–Q10).

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::Fixture;
use super::local_settle_tests::cut;
use super::routing::POLICY_KEY;
use super::still_allowed::{self, JournalPolicy, Leave};
use super::{batch_review, position_limits, recovery, recovery_ops, runs, store};
use crate::local::conflict_view;
use crate::local::publish::{self, BTN_END, BTN_PUBLISH};
use crate::local::settle;
use crate::local::work;
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::org;

fn revoke_checks_for(key: String) -> Box<dyn FnOnce(&mut Connection) + Send> {
    Box::new(move |conn| {
        store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: []}})).unwrap();
    })
}

fn grant_checks_for(key: String) -> Box<dyn FnOnce(&mut Connection) + Send> {
    Box::new(move |conn| {
        store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: ["test"]}})).unwrap();
    })
}

fn damage_policy(conn: &mut Connection) {
    conn.execute("UPDATE app_settings SET value_json = '{' WHERE key = ?1", [POLICY_KEY]).unwrap();
}

fn narrow_claude(conn: &mut Connection) {
    let org::store::Org { revision, mut draft, .. } = org::store::load(conn).unwrap();
    draft.enforced = true;
    draft.positions[0].grants.can_supervise = false;
    draft.positions[0].grants.can_review = false;
    let seat = json!({"agentId": "claude", "positionId": draft.positions[0].id, "departmentId": null, "reportsTo": null,
        "personalDuty": "", "limits": {}});
    draft.members = vec![serde_json::from_value(seat).unwrap()];
    assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
}

async fn restart_steps(f: &Fixture) {
    settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
    f.state.db.call(runs::recover).await.unwrap();
    recovery_ops::reconcile(&f.state).await;
}

/// Helper: half-written 1/3 run with check grant revoked.
async fn paused_half_scene(label: &str) -> (Fixture, Vec<(String, Vec<u8>)>, Vec<(String, Vec<u8>)>) {
    let f = Fixture::new(label).await;
    f.delivered(three).await;
    let before = contents(&f.user);
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let half = contents(&f.user);
    assert_ne!(half, before);
    let key = f.user.to_string_lossy().into_owned();
    f.state
        .db
        .call(move |conn| {
            revoke_checks_for(key)(conn);
            Ok(())
        })
        .await
        .unwrap();
    (f, before, half)
}

// Q1: When a paused half-written journal has a companion unfinished journal (another write-back,
// an unfinished undo, or an unreadable journal dir), `settle_journals_with` MUST NOT roll back
// the paused write-back or close its journal.
#[tokio::test(flavor = "multi_thread")]
async fn q1_paused_half_with_companion_journals() {
    let mut failures = Vec::new();
    for kind in ["other_writeback", "unfinished_undo", "unreadable_dir"] {
        let (f, _before, half) = paused_half_scene(&format!("acc-q1-{kind}")).await;
        let run_before = f.run(RUN).await.unwrap();
        let paused_id = run_before["writeBack"]["id"].as_str().unwrap().to_string();
        let journal_root = f.mirror.parent().unwrap().join("journal");
        let paused_dir = journal_root.join(&paused_id);
        assert!(paused_dir.is_dir(), "{kind}: paused journal missing before restart");

        match kind {
            "other_writeback" => {
                // Another valid open write-back journal for a non-existent file so it touches nothing of paused.
                let other_id = "wb-000000000000000000000001";
                let other_dir = journal_root.join(other_id);
                std::fs::create_dir_all(&other_dir).unwrap();
                let j = json!({
                    "version": 1, "id": other_id, "root": *f.user, "algo": "sha1",
                    "state": "Prepared", "created_at_ms": 1, "planned_dirs": [], "created_dirs": [],
                    "probes": [], "ops": [], "outcome": null
                });
                std::fs::write(other_dir.join("journal.json"), j.to_string()).unwrap();
            }
            "unfinished_undo" => {
                let undo_id = "un-000000000000000000000001";
                let undo_dir = journal_root.join(undo_id);
                std::fs::create_dir_all(&undo_dir).unwrap();
                let j = json!({
                    "version": 1, "id": undo_id, "root": *f.user, "algo": "sha1",
                    "state": "Prepared", "created_at_ms": 1, "planned_dirs": [], "created_dirs": [],
                    "probes": [], "ops": [], "outcome": null
                });
                std::fs::write(undo_dir.join("journal.json"), j.to_string()).unwrap();
            }
            "unreadable_dir" => {
                let bad_dir = journal_root.join("wb-bad000000000000000000001");
                std::fs::create_dir_all(&bad_dir).unwrap();
                std::fs::write(bad_dir.join("journal.json"), "{").unwrap();
            }
            _ => unreachable!(),
        }

        // Keep a snapshot of paused journal dir to inspect what recover_each did.
        restart_steps(&f).await;

        let after_files = contents(&f.user);
        let paused_still_open = crate::local::journal::read(&paused_dir).is_ok_and(|j| j.is_open());
        let run_after = f.run(RUN).await.unwrap();
        let msg = run_after["writeBack"]["message"].as_str().unwrap_or_default().to_string();
        eprintln!(
            "Q1[{kind}]: files_unchanged={}, paused_still_open={}, wb_state={}, msg={}",
            after_files == half,
            paused_still_open,
            run_after["writeBack"]["state"],
            msg
        );
        f.end().await;
        if after_files != half || !paused_still_open {
            failures.push(format!(
                "{kind}: files_unchanged={}, paused_still_open={}, wb_state={}",
                after_files == half,
                paused_still_open,
                run_after["writeBack"]["state"]
            ));
        }
    }
    assert!(failures.is_empty(), "Q1 companion rollback bug hit: {failures:?}");
}

// Q2: Message and event count during paused state: 3x refresh, 2x dispatch, 2x restart.
#[tokio::test(flavor = "multi_thread")]
async fn q2_paused_message_and_event_counts() {
    let (f, _before, half) = paused_half_scene("acc-q2-spam").await;
    // First restart enters paused state.
    restart_steps(&f).await;
    assert_eq!(contents(&f.user), half);

    let count_paused = |msgs: &[String]| msgs.iter().filter(|m| m.contains("上次写回停在了半路")).count();
    let paused_before = count_paused(&f.told().await);
    let mut rx = f.state.hub.tap_for_test();

    let folder = f.user.to_string_lossy().into_owned();
    let project = work::find(&f.state, &folder).await.unwrap().unwrap();
    // 3x refresh
    for _ in 0..3 {
        let _ = work::claim(&f.state, &project, false).await.unwrap_err();
    }
    let after_refresh = count_paused(&f.told().await);
    // 2x dispatch (new cards)
    for i in 0..2 {
        let pid = format!("plan_q2_{i}");
        f.card(&pid, json!({})).await;
        let _ = f.approve(&pid).await.unwrap_err();
    }
    let after_dispatch = count_paused(&f.told().await);
    // 2x restart
    for _ in 0..2 {
        restart_steps(&f).await;
    }
    let after_restart = count_paused(&f.told().await);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    eprintln!(
        "Q2: paused_before={paused_before}, after_refresh={after_refresh}, after_dispatch={after_dispatch}, after_restart={after_restart}, events={}",
        events.len()
    );
    assert_eq!(after_restart - paused_before, 0, "unexpected extra paused messages");
    assert_eq!(events.len(), 0, "unexpected extra events while paused: {events:?}");
    f.end().await;
}

// Q3: Other entries while paused, plus ending the paused run when policy is unreadable.
#[tokio::test(flavor = "multi_thread")]
async fn q3_other_entries_while_paused_and_end_unreadable() {
    // Part A: refresh, undo earlier write-back, end another run, before_sync, before_deletion.
    let f = Fixture::new("acc-q3-entries").await;
    f.delivered_as("plan_old", |c| std::fs::write(c.join("早先.txt"), "早先\n").unwrap()).await;
    f.click_on("run_plan_old", "publish").await.unwrap();
    f.delivered(three).await;
    let before_half = contents(&f.user);
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let half = contents(&f.user);
    let key = f.user.to_string_lossy().into_owned();
    f.state
        .db
        .call(move |conn| {
            revoke_checks_for(key)(conn);
            Ok(())
        })
        .await
        .unwrap();
    restart_steps(&f).await;

    let folder = f.user.to_string_lossy().into_owned();
    let project = work::find(&f.state, &folder).await.unwrap().unwrap();
    // 1. Refresh blocked, truthful, files untouched.
    let refresh_err = work::claim(&f.state, &project, false).await.unwrap_err();
    assert!(refresh_err.message.contains("这次刷新没有动你的文件夹"), "{}", refresh_err.message);
    assert_eq!(contents(&f.user), half);

    // 2. Undo earlier write-back blocked, files untouched.
    let older = f.run("run_plan_old").await.unwrap();
    let undo_err = recovery_ops::undo_write_back(
        &f.state,
        &f.session,
        "run_plan_old",
        &json!({"revision": older["revision"], "writeBackId": older["writeBack"]["id"]}),
    )
    .await
    .unwrap_err();
    assert!(undo_err.contains("等你决定"), "{undo_err}");
    assert_eq!(contents(&f.user), half);

    // 3. Direct operate/before_sync blocked with paused_half message, files untouched.
    let sync_err = crate::local::jobs::operate(
        &f.state,
        &project,
        &std::sync::atomic::AtomicBool::new(false),
        None,
        &crate::local::scan::Native,
        &mut |_, _, _| {},
    )
    .await
    .unwrap_err();
    let sync_msg = sync_err.to_string();
    assert!(sync_msg.contains("上次写回停在了半路"), "{sync_msg}");
    assert_eq!(contents(&f.user), half);

    // 4. Ending ANOTHER run while this one is paused: insert another REVIEWED run in same workspace.
    let mut other_run = f.run(RUN).await.unwrap();
    other_run["runId"] = json!("run_other_q3");
    other_run["writeBack"] = Value::Null;
    f.state.db.call(move |conn| runs::save_run(conn, "run_other_q3", &other_run)).await.unwrap();
    let other_end = json!({
        "action": "end", "revision": f.run("run_other_q3").await.unwrap()["revision"],
        "expectedSha": f.run("run_other_q3").await.unwrap()["candidateSha"],
        "idempotencyKey": "end-other-q3"
    });
    let _ = recovery_ops::confirm(&f.state, &f.session, "run_other_q3", &other_end).await;
    assert_eq!(contents(&f.user), half, "ending another run must not touch paused files");
    assert_eq!(f.open_journals(), 1);

    // 5. Ending the paused run itself when policy is UNREADABLE -> MUST still roll back byte-exact!
    f.state
        .db
        .call(|conn| {
            damage_policy(conn);
            Ok(())
        })
        .await
        .unwrap();
    f.click("end").await.unwrap_or_else(|e| panic!("end failed when policy unreadable: {}", e.message));
    assert_eq!(contents(&f.user), before_half, "end under unreadable policy must restore byte-exact");
    assert_eq!(f.open_journals(), 0);
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "ENDED");
    f.end().await;
}

// Q4: `assert_policy_of_landed` ignores `undo`, so a write-back that was later undone (undo.state == "undone"
// or "writing") skips policy check in `verify_landed` and `recovery_ops::settle` even after grant revocation.
#[tokio::test(flavor = "multi_thread")]
async fn q4_assert_policy_of_landed_skips_policy_after_undo() {
    let f = Fixture::new("acc-q4-undo").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    // Undo the write-back so the result is NO LONGER in the user's folder.
    let undo_req = json!({"revision": run["revision"], "writeBackId": run["writeBack"]["id"]});
    recovery_ops::undo_write_back(&f.state, &f.session, RUN, &undo_req).await.unwrap();
    let undone_run = f.run(RUN).await.unwrap();
    assert_eq!(undone_run["writeBack"]["state"], "written");
    assert_eq!(undone_run["writeBack"]["undo"]["state"], "undone");

    // Revoke grants!
    let key = f.user.to_string_lossy().into_owned();
    f.state
        .db
        .call(move |conn| {
            revoke_checks_for(key)(conn);
            Ok(())
        })
        .await
        .unwrap();

    // Check `assert_policy_of_landed` on undone run AND on undo.state == "writing".
    let r_undone = undone_run.clone();
    let mut r_undoing = undone_run.clone();
    r_undoing["writeBack"]["undo"]["state"] = json!("writing");
    let (res_undone, res_undoing) = f
        .state
        .db
        .call(move |conn| Ok((recovery::assert_policy_of_landed(conn, &r_undone), recovery::assert_policy_of_landed(conn, &r_undoing))))
        .await
        .unwrap();
    let verify_res = recovery::verify_landed(&f.state, &undone_run).await;
    eprintln!(
        "Q4: assert_policy_of_landed(undone)={res_undone:?}, assert_policy_of_landed(undoing)={res_undoing:?}, verify_landed(undone)={verify_res:?}"
    );
    // Fixed (Non-blocker 1): when undo is undone or writing, result is not in the folder -> must ask policy!
    assert!(res_undone.is_err(), "undone write-back must ask policy: {res_undone:?}");
    assert!(res_undoing.is_err(), "undoing write-back must ask policy: {res_undoing:?}");
    assert!(verify_res.is_err(), "verify_landed on undone write-back must ask policy: {verify_res:?}");
    // Also verify `assert_policy_of_landed` STILL checks policy for Git runs (used by mutation testing).
    let mut git_run = undone_run.clone();
    git_run["targetKind"] = Value::Null;
    let git_res = f.state.db.call(move |conn| Ok(recovery::assert_policy_of_landed(conn, &git_run))).await.unwrap();
    assert!(git_res.is_err(), "Git run must still check policy in assert_policy_of_landed");
    f.end().await;
}

// Q5: After auto-landing is refused under the lock -> BLOCKED vs INTERRUPTED+ORG_SCOPE_REFUSED:
// check whether the paid, reviewed result enters recovery and can be recovered after re-granting.
#[tokio::test(flavor = "multi_thread")]
async fn q5_blocked_vs_interrupted_recovery_visibility() {
    let f = Fixture::new("acc-q5-recover").await;
    f.delivered(three).await;
    let base_run = f.run(RUN).await.unwrap();
    assert_eq!(base_run["review"]["passed"], true);

    for (phase, reason, expect_visible) in [
        ("BLOCKED", "CHECK_PERMISSION", true),
        ("BLOCKED", "INSUFFICIENT_EVIDENCE", true),
        ("BLOCKED", "REVIEW_NOT_PERMITTED", true),
        ("INTERRUPTED", position_limits::SCOPE_REFUSED, true),
    ] {
        let mut r = base_run.clone();
        r["phase"] = json!(phase);
        r["blockReason"] = json!(reason);
        r["publishIntent"] = json!("");
        r["settled"] = json!(true);
        let vis_local = recovery::visible(&f.state, &r);
        let mut r_git = r.clone();
        r_git["targetKind"] = Value::Null;
        let vis_git = recovery::visible(&f.state, &r_git);
        eprintln!("Q5: phase={phase} reason={reason} -> visible(local)={vis_local}, visible(git)={vis_git}");
        assert_eq!(vis_local, expect_visible);
        assert_eq!(vis_git, expect_visible);
        if expect_visible {
            let agents = recovery::agents(&f.state, "claude").await;
            let insp = recovery::inspect(&f.state, &r, &agents, false).await.unwrap();
            let actions = insp.preview["actions"].as_array().unwrap();
            assert!(actions.contains(&json!("publish")), "INTERRUPTED+ORG_SCOPE_REFUSED should offer publish: {}", insp.preview);
        }
    }
    f.end().await;
}

// Q6: `inspect_with` guesses unreadable via `message.contains("读不出来")`.
// When SQLite fails to read `app_settings`, `ApiError::internal` yields "内核内部错误" (no "读不出来"),
// so `inspect_with` misclassifies it as revoked!
#[tokio::test(flavor = "multi_thread")]
async fn q6_unreadable_guess_and_read_policy_whole() {
    // 1. Damaged JSON in app_settings -> read_policy_whole returns error containing "读不出来".
    let f = Fixture::new("acc-q6-whole").await;
    f.delivered(three).await;
    let run = f.run(RUN).await.unwrap();
    f.state
        .db
        .call(|conn| {
            damage_policy(conn);
            Ok(())
        })
        .await
        .unwrap();
    let r = run.clone();
    let err_json = f.state.db.call(move |conn| Ok(recovery::assert_policy(conn, &r))).await.unwrap().unwrap_err();
    assert!(err_json.contains("读不出来"), "expected unreadable error from read_policy_whole: {err_json}");

    // 2. SQLite error (e.g. missing app_settings table) -> assert_policy returns "内核内部错误" (NO "读不出来")!
    let dir = crate::util::test_dir("acc-q6-sqlerr");
    let conn = crate::db::open_database(&dir).unwrap().conn;
    conn.execute("DROP TABLE app_settings", []).unwrap();
    let err_sql = recovery::assert_policy(&conn, &run).unwrap_err();
    eprintln!("Q6: assert_policy on SQLite error => {err_sql:?} (contains '读不出来' = {})", err_sql.contains("读不出来"));
    assert_eq!(err_sql, "内核内部错误");
    assert!(!err_sql.contains("读不出来"));
    f.end().await;
}

// Q8: Git user-click publish under candidate lock: revoked & damaged stop merge, narrowed position STILL merges.
#[tokio::test(flavor = "multi_thread")]
async fn q8_git_click_publish_under_lock_three_cases() {
    let f = Fixture::new("acc-q8-git-click").await;
    // Use the local mirror itself as a pure Git repo test via still_allowed::refused_click + git_landing::steps.
    f.delivered(three).await;
    let run = f.run(RUN).await.unwrap();
    let key = f.user.to_string_lossy().into_owned();

    // Case 1: revoked -> refused_click returns CHECK_PERMISSION.
    let k1 = key.clone();
    f.state
        .db
        .call(move |conn| {
            revoke_checks_for(k1)(conn);
            Ok(())
        })
        .await
        .unwrap();
    let r1 = still_allowed::refused_click(&f.state, &run, "请在恢复区再确认一次合入。").await.unwrap();
    assert_eq!(r1.reason, "CHECK_PERMISSION");
    assert!(r1.why.contains("已经撤掉了"), "{}", r1.why);

    // Case 2: damaged policy -> refused_click returns INSUFFICIENT_EVIDENCE ("读不出来").
    f.state
        .db
        .call(|conn| {
            damage_policy(conn);
            Ok(())
        })
        .await
        .unwrap();
    let r2 = still_allowed::refused_click(&f.state, &run, "请在恢复区再确认一次合入。").await.unwrap();
    assert_eq!(r2.reason, "INSUFFICIENT_EVIDENCE");
    assert!(r2.why.contains("读不出来") && !r2.why.contains("撤掉"), "{}", r2.why);

    // Case 3: re-granted + narrowed position -> refused_click returns None (user click ignores position).
    let k3 = key.clone();
    f.state
        .db
        .call(move |conn| {
            grant_checks_for(k3)(conn);
            narrow_claude(conn);
            Ok(())
        })
        .await
        .unwrap();
    let r3 = still_allowed::refused_click(&f.state, &run, "请在恢复区再确认一次合入。").await;
    assert!(r3.is_none(), "user click must ignore position: {r3:?}");
    f.end().await;
}

// Q9: `check_journal_policy` all branches + re-grant -> continue parity with fresh happy path.
#[tokio::test(flavor = "multi_thread")]
async fn q9_check_journal_policy_matrix_and_continue_parity() {
    let f = Fixture::new("acc-q9-matrix").await;
    f.delivered(three).await;
    let run = f.run(RUN).await.unwrap();
    let key = f.user.to_string_lossy().into_owned();

    // 1. Forward
    let r = run.clone();
    let p = f.state.db.call(move |conn| Ok(still_allowed::check_journal_policy(conn, &r))).await.unwrap();
    assert_eq!(p, JournalPolicy::Forward);

    // 2. Pause (revoked)
    let k = key.clone();
    let r = run.clone();
    let p = f
        .state
        .db
        .call(move |conn| {
            revoke_checks_for(k)(conn);
            Ok(still_allowed::check_journal_policy(conn, &r))
        })
        .await
        .unwrap();
    assert!(matches!(p, JournalPolicy::Pause { unreadable: false, .. }), "{p:?}");

    // 3. Plan mismatch AND grant revoked -> Rollback (approval checked first!)
    let mut bad_plan = run.clone();
    bad_plan["goal"] = json!("tampered goal");
    let p = f.state.db.call(move |conn| Ok(still_allowed::check_journal_policy(conn, &bad_plan))).await.unwrap();
    assert_eq!(p, JournalPolicy::Rollback);

    // 4. Policy unreadable -> Pause { unreadable: true }
    let r = run.clone();
    let p = f
        .state
        .db
        .call(move |conn| {
            damage_policy(conn);
            Ok(still_allowed::check_journal_policy(conn, &r))
        })
        .await
        .unwrap();
    assert!(matches!(p, JournalPolicy::Pause { unreadable: true, .. }), "{p:?}");

    // 5. Approval record unreadable (messages table missing) -> Pause { unreadable: true }
    let dir = crate::util::test_dir("acc-q9-unreadable-approval");
    let conn = crate::db::open_database(&dir).unwrap().conn;
    conn.execute("DROP TABLE messages", []).unwrap();
    let p = still_allowed::check_journal_policy(&conn, &run);
    assert!(matches!(p, JournalPolicy::Pause { unreadable: true, ref why } if why.contains("审批记录现在读不出来")), "{p:?}");

    // 6. Pause -> re-grant -> publish vs fresh publish field-by-field parity.
    let f_fresh = Fixture::new("acc-q9-fresh").await;
    f_fresh.delivered(three).await;
    f_fresh.click("publish").await.unwrap();
    let run_fresh = f_fresh.run(RUN).await.unwrap();

    let (f_paused, _before, _half) = paused_half_scene("acc-q9-cont").await;
    restart_steps(&f_paused).await;
    let k2 = f_paused.user.to_string_lossy().into_owned();
    f_paused
        .state
        .db
        .call(move |conn| {
            grant_checks_for(k2)(conn);
            Ok(())
        })
        .await
        .unwrap();
    f_paused.click("publish").await.unwrap();
    let run_cont = f_paused.run(RUN).await.unwrap();

    assert_eq!(read(f_paused.user.join("说明.txt")), "成员写的\r\n");
    assert_eq!(read(f_paused.user.join("新/里/页.txt")), "新页\n");
    assert!(!f_paused.user.join("别的.txt").exists());
    assert_eq!(run_cont["phase"], run_fresh["phase"]);
    assert_eq!(run_cont["settled"], run_fresh["settled"]);
    assert_eq!(run_cont["writeBack"]["state"], run_fresh["writeBack"]["state"]);
    assert_eq!(run_cont["writeBack"]["fileCount"], run_fresh["writeBack"]["fileCount"]);
    assert_eq!(run_cont["writeBack"]["files"], run_fresh["writeBack"]["files"]);
    assert_eq!(run_cont["writeBack"]["completedAfterRestart"], json!(true));
    assert!(run_fresh["writeBack"].get("completedAfterRestart").is_none());

    f.end().await;
    f_fresh.end().await;
    f_paused.end().await;
}

// Q10 + mutation anchors: verify `paused_half` wording separation, `in_the_folder` via publish,
// and `before_sync` refusing paused half-written state.
#[tokio::test(flavor = "multi_thread")]
async fn q10_happy_path_click_publish_and_overwrite_and_mutation_anchors() {
    // Anchor 1: paused_half wording separation (revoked vs unreadable).
    let revoked_msg = publish::paused_half("授权撤了。", false);
    assert!(revoked_msg.contains(BTN_PUBLISH) && revoked_msg.contains(BTN_END) && !revoked_msg.contains("没能核对授权"), "{revoked_msg}");
    let unreadable_msg = publish::paused_half("读不出来", true);
    assert!(
        unreadable_msg.contains("没能核对授权") && unreadable_msg.contains("没有自动恢复") && !unreadable_msg.contains(BTN_PUBLISH),
        "{unreadable_msg}"
    );

    // Anchor 2: user click overwrite happy path (no revoke) writes cleanly and leaves 0 open journals.
    let f = Fixture::new("acc-q10-overwrite").await;
    f.delivered(three).await;
    std::fs::write(f.user.join("说明.txt"), "用户版本\r\n").unwrap();
    let _ = f.click("publish").await.unwrap_err();
    let view = conflict_view::conflict_content(&f.state, &f.session, RUN, "说明.txt").await.unwrap();
    let seen = view["seen"].as_str().unwrap().to_string();
    let preview = f.preview().await;
    let req = json!({
        "action": "overwrite",
        "revision": preview["revision"],
        "expectedSha": preview["expectedSha"],
        "idempotencyKey": "q10-ow-ok",
        "shown": preview["shown"],
        "decisions": [{"path": "说明.txt", "choice": "useMember", "seen": seen}],
    });
    recovery_ops::confirm(&f.state, &f.session, RUN, &req).await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["writeBack"]["state"], f.open_journals()), (&json!("PUBLISHED"), &json!("written"), 0));

    // Anchor 3: Leave::refused_local returns None on happy path with no org.
    let leave = Leave { workspace_key: f.user.to_string_lossy().into_owned(), checks: vec!["test".into()], ..Leave::default() };
    assert!(leave.grant_refused(&f.state).await.is_none());

    // Keep unused helper quiet under clippy while verifying copy_dir_all exists if needed.
    let _ = HashSet::<String>::new();
    let _ = batch_review::COMMAND_APPROVAL_MEANING;
    f.end().await;
}
