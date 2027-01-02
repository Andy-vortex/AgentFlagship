//! What the user takes back while their click on "write back" or "overwrite" stands in line for the
//! folder, what a start pauses when grants are revoked or unreadable, and what a start ends without
//! asking when files are already written in full (`still_allowed`). The end of a run by itself is in
//! `review_gate_tests.rs`.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::local_guard_tests::candidate;
use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::Fixture;
use super::local_settle_tests::cut;
use super::routing::POLICY_KEY;
use super::still_allowed::{self, NotAllowed};
use super::store;
use crate::error::ApiError;
use crate::local::publish::{self, BTN_END, BTN_PUBLISH, Landing};
use crate::local::work::{self, Hold};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{conflict_view, routes};
use crate::org;

/// Only against a test that hangs; it says nothing about how fast anything is.
pub(crate) const HANG_GUARD: Duration = Duration::from_secs(60);

/// Returns once somebody stands in line for the project that is `held`.
pub(crate) async fn in_line(held: &Hold) {
    let turn = work::turn(&held.project().mirror_path);
    let waits = async {
        // The table of turns, whoever has it, `turn` here, and the one who waits.
        while Arc::strong_count(&turn) < 4 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HANG_GUARD, waits).await.expect("nobody ever waited for the folder");
}

type Change = Box<dyn FnOnce(&mut Connection) + Send>;

/// Claude, who leads and reviews, may do neither.
pub(crate) fn narrowed(conn: &mut Connection) {
    let org::store::Org { revision, mut draft, .. } = org::store::load(conn).unwrap();
    draft.enforced = true;
    draft.positions[0].grants.can_supervise = false;
    draft.positions[0].grants.can_review = false;
    let seat = json!({"agentId": "claude", "positionId": draft.positions[0].id, "departmentId": null, "reportsTo": null,
        "personalDuty": "", "limits": {}});
    draft.members = vec![serde_json::from_value(seat).unwrap()];
    assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
}

pub(crate) fn limits_off(conn: &mut Connection) {
    let org::store::Org { revision, mut draft, .. } = org::store::load(conn).unwrap();
    draft.enforced = false;
    assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
}

fn damaged(conn: &mut Connection) {
    conn.execute("UPDATE app_settings SET value_json = '{' WHERE key = ?1", [POLICY_KEY]).unwrap();
}

impl Fixture {
    fn checks(&self, checks: Value) -> Change {
        let key = self.user.to_string_lossy().into_owned();
        Box::new(move |conn| {
            store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: checks}})).unwrap();
        })
    }

    async fn change(&self, change: Change) {
        let done = self.state.db.call(move |conn| {
            change(conn);
            Ok(())
        });
        done.await.unwrap();
    }

    /// The click, during which `change` is made: after it was claimed, and before it has the folder.
    async fn click_in_line(&self, action: &str, change: Change) -> Result<Value, ApiError> {
        let held = work::hold(&self.state, &self.user.to_string_lossy()).await.unwrap().unwrap();
        let meanwhile = async {
            in_line(&held).await;
            assert_eq!(self.run(RUN).await.unwrap()["phase"], "PUBLISHING", "not claimed yet");
            self.change(change).await;
            drop(held);
        };
        tokio::join!(self.click(action), meanwhile).0
    }

    /// Written to the end: everything of [`three`], and the copy has it too.
    async fn assert_written(&self, label: &str) {
        let run = self.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], &run["writeBack"]["state"]), (&json!("PUBLISHED"), &json!("written")), "{label}: {run}");
        assert_eq!(run["settled"], true, "{label}: {run}");
        assert_eq!(json!(self.head().await), run["candidateSha"], "{label}: the copy did not follow");
        assert_eq!(
            (read(self.user.join("说明.txt")), read(self.user.join("新/里/页.txt"))),
            ("成员写的\r\n".into(), "新页\n".into()),
            "{label}"
        );
        assert!(!self.user.join("别的.txt").exists() && self.open_journals() == 0, "{label}");
    }
}

// The answer to `stopped` may be the leave to go on, after which a stop is not promised any more: a question
// that can take time has to come before it, and one that is refused leaves nothing behind.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_asked_with_the_lock_in_hand_and_before_the_leave_to_go_on() {
    let f = Fixture::new("r6b2-order").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    let order = std::sync::Mutex::new(Vec::new());
    let allowed = async {
        let free = work::turn(&f.mirror).try_lock().is_ok();
        order.lock().unwrap().push(if free { "asked without the lock" } else { "asked" });
        Some(NotAllowed { reason: "CHECK_PERMISSION", why: "不行。".into() })
    };
    let landing = publish::land(&f.state, &integration, &run, None, allowed, || {
        order.lock().unwrap().push("went on");
        false
    });
    let landing = landing.await;
    assert!(matches!(&landing, Landing::NotAllowed(refused) if refused.why == "不行。"), "{landing:?}");
    assert_eq!(*order.lock().unwrap(), ["asked"]);
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    f.finished().await;
}

const REVOKED: &str = "没有写回，你的文件夹保持原样。当前工作区对检查“test”的自动验证批准已经撤掉了。请先在「调度策略」的“自动验证批准”里重新勾上。请在恢复区点“写回文件夹”再试。";

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_taken_back_while_the_click_waits_stops_the_write_back() {
    let f = Fixture::new("r6b2-click").await;
    let run = f.delivered(three).await;
    let before = super::local_run_tests::files(&f.user);
    let unread = "没有写回，你的文件夹保持原样。授权的记录现在读不出来，没法核对。请在恢复区点“写回文件夹”再试。";
    let of_another = |conn: &mut Connection| {
        conn.execute("UPDATE sessions SET supervisor_agent_id = 'codex'", []).unwrap();
    };
    let back = |conn: &mut Connection| {
        conn.execute("UPDATE sessions SET supervisor_agent_id = 'claude'", []).unwrap();
    };
    let cases: [(Change, &str, Change); 3] = [
        (f.checks(json!([])), REVOKED, f.checks(json!(["test"]))),
        (Box::new(damaged), unread, f.checks(json!(["test"]))),
        (
            Box::new(of_another),
            "没有写回，你的文件夹保持原样。原方案、主控或工作区无法核对，只能查看原记录。可以结束这一轮，重新派工。",
            Box::new(back),
        ),
    ];
    for (change, why, undone) in cases {
        let refused = f.click_in_line("publish", change).await.expect_err("written");
        assert_eq!((refused.code, refused.message.as_str()), (Some("WRITEBACK_FAILED"), why));
        assert_eq!((super::local_run_tests::files(&f.user), f.open_journals()), (before.clone(), 0), "something was written");
        assert_eq!(json!(f.head().await), run["originalSha"], "the copy moved");
        let now = f.run(RUN).await.unwrap();
        assert_eq!((&now["phase"], &now["writeBack"]["state"]), (&json!("REVIEWED"), &json!("failed")), "{now}");
        // Until that is put right there is only the way out.
        assert_eq!(f.preview().await["actions"], json!(["end"]));
        f.change(undone).await;
        assert!(f.preview().await["actions"].as_array().unwrap().contains(&json!("publish")));
    }
    // And the agreement of the user is still good for a click.
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("granted again").await;
    f.finished().await;
}

// Per-file overwrite also re-asks grants + approved plan (and never position) after prepare_overwrite
// and runs::claim, under the project lock, before the first byte is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_taken_back_stops_overwrite_under_the_lock() {
    let f = Fixture::new("r6b2-overwrite").await;
    f.delivered(three).await;
    // Create a conflict on 说明.txt so overwrite is offered.
    std::fs::write(f.user.join("说明.txt"), "用户自己改的\r\n").unwrap();
    let before = contents(&f.user);
    let conflict = f.click("publish").await.unwrap_err();
    assert_eq!(conflict.code, Some("WRITEBACK_CONFLICT"), "{}", conflict.message);

    let view = conflict_view::conflict_content(&f.state, &f.session, RUN, "说明.txt").await.unwrap();
    let seen = view["seen"].as_str().unwrap().to_string();

    async fn send_overwrite(f: &Fixture, key: &str, seen: &str) -> Result<Value, ApiError> {
        let preview = f.preview().await;
        let req = json!({
            "action": "overwrite",
            "revision": preview["revision"],
            "expectedSha": preview["expectedSha"],
            "idempotencyKey": key,
            "shown": preview["shown"],
            "decisions": [{"path": "说明.txt", "choice": "useMember", "seen": seen}],
        });
        super::recovery_ops::confirm(&f.state, &f.session, RUN, &req).await
    }

    // Revoked right after the lock is held and before re-check -> nothing written.
    let ws = f.user.to_string_lossy().into_owned();
    let key = ws.clone();
    still_allowed::hook::before_ask(&ws, RUN, move |conn| {
        store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: []}})).unwrap();
    });
    let refused = send_overwrite(&f, "ow-revoked", &seen).await.expect_err("overwritten after revoke");
    assert_eq!((refused.code, refused.message.as_str()), (Some("WRITEBACK_FAILED"), REVOKED));
    assert_eq!((contents(&f.user), f.open_journals()), (before.clone(), 0), "overwrite touched folder after revoke");

    // Re-grant, then damage policy right before re-check -> nothing written, told as unreadable (not revoked).
    f.change(f.checks(json!(["test"]))).await;
    // Re-create conflict state so overwrite is offered again.
    let _ = f.click("publish").await.unwrap_err();
    let view = conflict_view::conflict_content(&f.state, &f.session, RUN, "说明.txt").await.unwrap();
    let seen = view["seen"].as_str().unwrap().to_string();
    still_allowed::hook::before_ask(&ws, RUN, damaged);
    let refused = send_overwrite(&f, "ow-damaged", &seen).await.expect_err("overwritten when unreadable");
    assert!(refused.message.contains("读不出来") && !refused.message.contains("撤掉"), "{}", refused.message);
    assert_eq!((contents(&f.user), f.open_journals()), (before.clone(), 0), "overwrite touched folder when unreadable");

    // Re-grant and narrow position under the lock -> user's own overwrite ignores position and succeeds.
    f.change(f.checks(json!(["test"]))).await;
    let _ = f.click("publish").await.unwrap_err();
    let view = conflict_view::conflict_content(&f.state, &f.session, RUN, "说明.txt").await.unwrap();
    let seen = view["seen"].as_str().unwrap().to_string();
    still_allowed::hook::before_ask(&ws, RUN, narrowed);
    send_overwrite(&f, "ow-position-ok", &seen).await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("overwrite with narrowed position").await;
    f.finished().await;
}

// Positions bind members. The click is the user's own act.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_does_not_stop_the_users_own_write_back() {
    let f = Fixture::new("r6b2-position").await;
    f.delivered(three).await;
    f.click_in_line("publish", Box::new(narrowed)).await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("narrowed").await;
    f.finished().await;
}

/// A click that stopped after the first file, and one more that was refused in line.
async fn half_and_refused(label: &str) -> (Fixture, Vec<(String, Vec<u8>)>) {
    let f = Fixture::new(label).await;
    f.delivered(three).await;
    let before = contents(&f.user);
    f.faults(cut(CrashPoint::AfterOp(0)));
    f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let (half, id) = (contents(&f.user), f.run(RUN).await.unwrap()["writeBack"]["id"].clone());
    assert_ne!(half, before, "nothing was written yet");
    let refused = f.click_in_line("publish", f.checks(json!([]))).await.expect_err("written");
    assert_eq!((contents(&f.user), f.open_journals()), (half, 1), "a file was moved");
    let told = &refused.message;
    assert!(told.contains("上次写回停在了半路") && told.contains("“test”的自动验证批准已经撤掉了"), "{told}");
    assert!(told.contains(BTN_END) && told.contains(BTN_PUBLISH) && !told.contains("保持原样"), "{told}");
    assert!(!told.contains("重启本软件时"), "must not promise restart will finish after revoke: {told}");
    // The recovery list says the same, and offers the way out.
    let shown = f.preview().await;
    assert_eq!((&shown["phase"], &shown["actions"]), (&json!("REVIEWED"), &json!(["end"])), "{shown}");
    let wb_msg = shown["writeBack"]["message"].as_str().unwrap_or_default();
    assert_eq!(shown["writeBack"]["state"], "unfinished", "{shown}");
    assert!(wb_msg.contains("上次写回停在了半路") && wb_msg.contains(BTN_END), "{wb_msg}");
    assert!(!wb_msg.contains("请在恢复区点“写回文件夹”再试"), "must not tell user to click unavailable button: {wb_msg}");
    assert!(!wb_msg.contains("重启本软件时"), "must not promise restart will finish: {wb_msg}");
    assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["id"], id, "forgot whose journal it is");
    (f, before)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_written_run_that_is_refused_keeps_every_way_on() {
    let (f, before) = half_and_refused("r6b2-half-end").await;
    f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "not put back");
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "ENDED");
    f.finished().await;

    let (f, _) = half_and_refused("r6b2-half-on").await;
    f.change(f.checks(json!(["test"]))).await;
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("granted again").await;
    f.finished().await;
}

/// Written, and the copy could not follow.
async fn behind(label: &str) -> Fixture {
    let f = Fixture::new(label).await;
    f.delivered(three).await;
    let stray = f.mirror.join("挡路.txt");
    let block = stray.clone();
    f.faults(TestHooks { before_place: Some(Arc::new(move |_, _| std::fs::write(&block, "x").unwrap())), ..Default::default() });
    f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    std::fs::remove_file(stray).unwrap();
    assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["state"], "written");
    f
}

// Its files are the member's already: whatever was taken back since, the run comes to its end and says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_asks_nobody_about_a_write_back_already_written() {
    let f = behind("r6b2-start-behind").await;
    f.change(f.checks(json!([]))).await;
    f.change(Box::new(narrowed)).await;
    f.restart().await;
    f.assert_written("behind").await;
    assert!(f.said("已写回你的文件夹").await);
    f.finished().await;
}

// "Not written" would be untrue.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_is_in_the_folder_is_not_refused_any_more() {
    let f = behind("r6b2-behind").await;
    f.click_in_line("publish", f.checks(json!([]))).await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("behind").await;
    f.finished().await;
}

// ---- half written and taken back: invariants 乙, 丙, 丁, 戊 ----

/// A write-back that stopped after its first file, whose check the user took back since; an older result of
/// another run is in the folder in full.
struct Scene {
    f: Fixture,
    before: Vec<(String, Vec<u8>)>,
}

impl Scene {
    async fn half(label: &str) -> Scene {
        let f = Fixture::new(label).await;
        f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("早先.txt"), "早先的\n").unwrap()).await;
        f.click_on("run_plan_b", "publish").await.unwrap_or_else(|e| panic!("{}", e.message));
        f.delivered(three).await;
        let before = contents(&f.user);
        f.faults(cut(CrashPoint::AfterOp(0)));
        let _ = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        f.change(f.checks(json!([]))).await;
        Scene { f, before }
    }

    /// The files of the member that are in the folder, of the three there are.
    fn written(&self) -> usize {
        let now = contents(&self.f.user);
        let had = |all: &[(String, Vec<u8>)], name: &str| all.iter().find(|(path, _)| path == name).map(|(_, bytes)| bytes.clone());
        ["说明.txt", "新/里/页.txt", "别的.txt"].iter().filter(|name| had(&now, name) != had(&self.before, name)).count()
    }

    async fn run_restart_steps(&self) {
        crate::local::settle::recover_all(&self.f.state.data_dir, &self.f.state.db).await.unwrap();
        self.f.state.db.call(super::runs::recover).await.unwrap();
        super::recovery_ops::reconcile(&self.f.state).await;
    }
}

// Invariant 戊: truthful wording while kernel runs (refresh never claims "你的文件夹没有动过",
// and recovery panel never tells the user to click unavailable BTN_PUBLISH).
#[tokio::test(flavor = "multi_thread")]
async fn half_written_and_taken_back_waits_for_the_user_while_the_kernel_runs() {
    let s = Scene::half("r6b2-scene-stays").await;
    assert_eq!((s.written(), s.f.open_journals()), (1, 1));
    let shown = s.f.preview().await;
    assert_eq!(shown["actions"], json!(["end"]));
    let wb_msg = shown["writeBack"]["message"].as_str().unwrap_or_default();
    assert!(!wb_msg.contains("请在恢复区点“写回文件夹”再试"), "false button prompt: {wb_msg}");
    assert!(wb_msg.contains(BTN_END) && wb_msg.contains("上次写回停在了半路"), "{wb_msg}");

    let _publish = s.f.click("publish").await.expect_err("written");
    let folder = s.f.user.to_string_lossy().into_owned();
    let project = work::find(&s.f.state, &folder).await.unwrap().unwrap();
    let Err(refresh) = work::claim(&s.f.state, &project, false).await else { panic!("refreshed") };
    assert!(!refresh.message.contains("你的文件夹没有动过"), "false refresh message: {}", refresh.message);
    assert!(refresh.message.contains("这次刷新没有动你的文件夹"), "{}", refresh.message);

    let older = s.f.run("run_plan_b").await.unwrap();
    let input = json!({"revision": older["revision"], "writeBackId": older["writeBack"]["id"]});
    let _undo = super::recovery_ops::undo_write_back(&s.f.state, &s.f.session, "run_plan_b", &input).await.unwrap_err();
    s.f.card("plan_c", json!({})).await;
    let _next = s.f.approve("plan_c").await.unwrap_err();
    let run = s.f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], s.written(), s.f.open_journals()), (&json!("REVIEWED"), 1, 1), "{run}");
    assert_eq!(s.f.preview().await["actions"], json!(["end"]));
    s.f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    let run = s.f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], contents(&s.f.user), s.f.open_journals()), (&json!("ENDED"), s.before.clone(), 0), "{run}");
    s.f.end().await;
}

// Invariants 乙 & 丁: on restart with revoked grant, half-written write-back pauses at 1/3 (never finishes
// to 3/3); journal stays consistent across (1) another restart, (2) end -> byte-exact restore, and
// (3) re-grant -> continue to 3/3.
#[tokio::test(flavor = "multi_thread")]
async fn half_written_and_taken_back_pauses_on_restart_and_supports_all_three_ways() {
    // Path 1 & 2: restart -> paused at 1/3 -> restart again (still paused at 1/3) -> end (byte-exact restore).
    let s = Scene::half("r6b2-restart-pause-end").await;
    let half_bytes = contents(&s.f.user);
    assert_eq!((s.written(), s.f.open_journals()), (1, 1));

    s.run_restart_steps().await;
    let run = s.f.run(RUN).await.unwrap();
    assert_eq!(
        (&run["phase"], &run["writeBack"]["state"], s.written(), s.f.open_journals()),
        (&json!("REVIEWED"), &json!("unfinished"), 1, 1),
        "{run}"
    );
    assert_eq!(contents(&s.f.user), half_bytes, "restart moved user files while grant was revoked");
    let msg = run["writeBack"]["message"].as_str().unwrap_or_default();
    assert!(msg.contains("上次写回停在了半路") && msg.contains("撤掉") && msg.contains(BTN_END) && msg.contains(BTN_PUBLISH), "{msg}");
    assert!(!msg.contains("已经接着做完") && !msg.contains("请在恢复区点“写回文件夹”再试"), "{msg}");
    assert!(s.f.said("上次写回停在了半路").await, "session was not told of pause");
    let shown = s.f.preview().await;
    assert_eq!(shown["actions"], json!(["end"]), "{shown}");

    // Second restart while still revoked: stays paused at 1/3, journal still open and intact.
    s.run_restart_steps().await;
    assert_eq!((contents(&s.f.user), s.written(), s.f.open_journals()), (half_bytes, 1, 1));

    // End: restores every file byte-for-byte to before write-back, closes journal.
    s.f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    let run = s.f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], contents(&s.f.user), s.f.open_journals()), (&json!("ENDED"), s.before.clone(), 0), "{run}");
    s.f.end().await;

    // Path 3: restart -> paused at 1/3 -> re-grant -> continue via publish -> 3/3 written and settled.
    let s = Scene::half("r6b2-restart-pause-continue").await;
    let half_bytes = contents(&s.f.user);
    s.run_restart_steps().await;
    assert_eq!((contents(&s.f.user), s.written(), s.f.open_journals()), (half_bytes, 1, 1));

    s.f.change(s.f.checks(json!(["test"]))).await;
    let shown = s.f.preview().await;
    assert!(shown["actions"].as_array().unwrap().contains(&json!("publish")), "{shown}");
    s.f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    s.f.assert_written("continued after re-grant").await;
    s.f.end().await;
}

// Invariant 丙 & 丁: when policy is unreadable on restart, half-written write-back neither finishes nor
// auto-rolls-back, states "没能核对" (never "已撤销"), and still allows ending or continuing once fixed.
#[tokio::test(flavor = "multi_thread")]
async fn half_written_and_unreadable_policy_pauses_without_rollback_or_false_revoked_wording() {
    let f = Fixture::new("r6b2-restart-unreadable").await;
    f.delivered(three).await;
    let before = contents(&f.user);
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let half_bytes = contents(&f.user);
    assert_ne!(half_bytes, before);
    f.change(Box::new(damaged)).await;

    crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
    f.state.db.call(super::runs::recover).await.unwrap();
    super::recovery_ops::reconcile(&f.state).await;

    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["writeBack"]["state"], f.open_journals()), (&json!("REVIEWED"), &json!("unfinished"), 1), "{run}");
    assert_eq!(contents(&f.user), half_bytes, "must neither finish nor auto-rollback when policy unreadable");
    let msg = run["writeBack"]["message"].as_str().unwrap_or_default();
    assert!(msg.contains("没能核对") && msg.contains("没有自动恢复") && !msg.contains("撤掉") && !msg.contains("已撤销"), "{msg}");
    let shown = f.preview().await;
    assert_eq!(shown["actions"], json!(["end"]), "{shown}");
    let preview_msg = shown["writeBack"]["message"].as_str().unwrap_or_default();
    assert!(preview_msg.contains("没能核对") && !preview_msg.contains("已撤销"), "{preview_msg}");

    // Ending still restores every file byte-for-byte.
    f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0));
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "ENDED");
    f.finished().await;
}

// R6B2Q item 3: classification of unreadable vs revoked policy comes from `PolicyError` enum,
// never from guessing substrings like "读不出来".
#[tokio::test(flavor = "multi_thread")]
async fn policy_error_classifies_by_type_not_message_wording() {
    use super::recovery::{PolicyError, check_policy, paused_half_for_policy};

    // Reworded unreadable message without "读不出来" still produces unreadable wording.
    let unread_msg = paused_half_for_policy(&PolicyError::Unreadable("数据库临时打不开".into()));
    assert!(unread_msg.contains("没能核对") && unread_msg.contains("没有自动恢复") && !unread_msg.contains("已撤销"), "{unread_msg}");
    // Revoked message deliberately containing "读不出来" still produces revoked wording.
    let revoked_msg = paused_half_for_policy(&PolicyError::Revoked("故意含读不出来四字的撤销说明".into()));
    assert!(
        !revoked_msg.contains("没能核对") && !revoked_msg.contains("没有自动恢复") && revoked_msg.contains(BTN_PUBLISH),
        "{revoked_msg}"
    );

    // End-to-end check_policy returns Unreadable vs Revoked enum variants accurately.
    let f = Fixture::new("r6b2q-policy-enum").await;
    let run = f.delivered(three).await;
    f.change(f.checks(json!([]))).await;
    let r1 = run.clone();
    let err_revoked = f.state.db.call(move |conn| Ok(check_policy(conn, &r1))).await.unwrap().unwrap_err();
    assert!(matches!(err_revoked, PolicyError::Revoked(_)), "{err_revoked:?}");

    f.change(Box::new(damaged)).await;
    let r2 = run.clone();
    let err_unreadable = f.state.db.call(move |conn| Ok(check_policy(conn, &r2))).await.unwrap().unwrap_err();
    assert!(matches!(err_unreadable, PolicyError::Unreadable(_)), "{err_unreadable:?}");
    f.finished().await;
}

// R6B2Q item 4: `assert_policy_of_landed` shares `publish::in_the_folder` with `publish::land`
// so a written run whose `writeBack.undo` is non-null (`writing` / `undone`) is no longer treated
// as "in the folder" and still asks policy in `verify_landed` and `recovery_ops::settle`.
#[tokio::test(flavor = "multi_thread")]
async fn undone_or_undoing_write_back_still_asks_policy_in_verify_and_settle() {
    let f = Fixture::new("r6b2q-undone-policy").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    // Revoke grants after write-back succeeded.
    f.change(f.checks(json!([]))).await;

    let base = f.run(RUN).await.unwrap();
    assert_eq!(base["writeBack"]["state"], "written");
    assert!(base["writeBack"]["undo"].is_null());

    // 1. Written and undo == null: still in the folder -> verify_landed does not ask policy.
    assert!(super::recovery::verify_landed(&f.state, &base).await.is_ok(), "landed run with null undo must skip policy");

    // 2. Written + undo.state == "writing" or "undone": no longer in the folder -> both verify_landed
    //    and recovery_ops::settle must ask policy and refuse while grants are revoked.
    for undo_state in ["writing", "undone"] {
        let mut modified = base.clone();
        modified["phase"] = json!("REVIEWED");
        modified["settled"] = json!(false);
        modified["writeBack"]["undo"] = json!({"id": "un-test0001", "state": undo_state});
        let m = modified.clone();
        f.state.db.call(move |conn| super::runs::save_run(conn, RUN, &m)).await.unwrap();
        let stored = f.run(RUN).await.unwrap();

        let v_err = super::recovery::verify_landed(&f.state, &stored).await.unwrap_err();
        assert!(v_err.contains("已撤销"), "undo.state={undo_state} must fail verify_landed when revoked: {v_err}");
        let settled = super::recovery_ops::settle(&f.state, &stored, "should not settle").await;
        assert!(!settled, "undo.state={undo_state} must not settle when grants are revoked");
    }
    f.finished().await;
}

// R6B2R Blocker 1 extra matrix: two paused journals simultaneously, one paused + one wanted (goes forward),
// and companion journal ids sorting both before and after the paused journal id.
#[tokio::test(flavor = "multi_thread")]
async fn paused_companions_matrix_two_paused_forward_and_order_reversed() {
    async fn make_half(f: &Fixture) -> (Vec<(String, Vec<u8>)>, Vec<(String, Vec<u8>)>) {
        f.delivered(three).await;
        let before = contents(&f.user);
        f.faults(cut(CrashPoint::AfterOp(0)));
        let _ = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        let half = contents(&f.user);
        assert_ne!(half, before);
        (before, half)
    }
    async fn restart(f: &Fixture) {
        crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
        f.state.db.call(super::runs::recover).await.unwrap();
        super::recovery_ops::reconcile(&f.state).await;
    }

    // Case 1: Two paused journals simultaneously -> both stay open and untouched byte-for-byte.
    {
        let f = Fixture::new("r6b2r-two-paused").await;
        let (_before, half) = make_half(&f).await;
        let run1 = f.run(RUN).await.unwrap();
        let id1 = run1["writeBack"]["id"].as_str().unwrap().to_string();
        let jroot = f.mirror.parent().unwrap().join("journal");
        let j1_bytes = std::fs::read(jroot.join(&id1).join("journal.json")).unwrap();

        let id2 = "wb-000000000000000000000002";
        let j2_dir = jroot.join(id2);
        std::fs::create_dir_all(&j2_dir).unwrap();
        let mut j2 = crate::local::journal::read(&jroot.join(&id1)).unwrap();
        j2.id = id2.into();
        j2.ops.clear();
        j2.planned_dirs.clear();
        j2.created_dirs.clear();
        crate::local::journal::write(&j2_dir, &j2).unwrap();
        let j2_json = std::fs::read_to_string(j2_dir.join("journal.json")).unwrap();
        let mut run2 = run1.clone();
        run2["runId"] = json!("run_plan_paused_2");
        run2["planId"] = json!("plan_paused_2");
        run2["writeBack"]["id"] = json!(id2);
        run2["writeBack"]["state"] = json!("unfinished");
        f.card("plan_paused_2", json!({})).await;
        let sid = f.session.clone();
        let r2_save = run2.clone();
        f.state
            .db
            .call(move |conn| {
                let card = store::plan_card(conn, &sid, "plan_paused_2", None).unwrap();
                let mut payload = card["planPayload"].clone();
                payload["status"] = json!("APPROVED");
                payload["runId"] = json!("run_plan_paused_2");
                payload["proposedTasks"] = r2_save["tasks"].clone();
                payload["originalGoal"] = r2_save["goal"].clone();
                payload["revisionCount"] = r2_save["revisionCount"].clone();
                payload["attachmentIds"] = r2_save["attachmentIds"].clone();
                payload["disablePrerequisites"] = r2_save["disablePrerequisites"].clone();
                store::update_message(
                    conn,
                    card["id"].as_str().unwrap(),
                    store::MessagePatch { plan_payload: Some(payload), ..Default::default() },
                )
                .unwrap();
                super::runs::save_run(conn, "run_plan_paused_2", &r2_save).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        f.change(f.checks(json!([]))).await;

        restart(&f).await;
        assert_eq!(contents(&f.user), half, "user files must stay byte-exact with two paused journals");
        assert_eq!(std::fs::read(jroot.join(&id1).join("journal.json")).unwrap(), j1_bytes, "paused #1 journal.json touched");
        assert_eq!(std::fs::read_to_string(j2_dir.join("journal.json")).unwrap(), j2_json, "paused #2 journal.json touched");
        assert!(crate::local::journal::read(&jroot.join(&id1)).is_ok_and(|j| j.is_open()));
        assert!(crate::local::journal::read(&j2_dir).is_ok_and(|j| j.is_open()));
        let r1 = f.run(RUN).await.unwrap();
        assert!(r1["writeBack"]["message"].as_str().unwrap_or_default().contains("程序没有继续写回"), "{r1}");
        f.finished().await;
    }

    // Case 2: One paused journal + one wanted companion that should go forward.
    {
        let f = Fixture::new("r6b2r-paused-plus-forward").await;
        let (_before, half) = make_half(&f).await;
        let run1 = f.run(RUN).await.unwrap();
        let id1 = run1["writeBack"]["id"].as_str().unwrap().to_string();
        let jroot = f.mirror.parent().unwrap().join("journal");
        let j1_bytes = std::fs::read(jroot.join(&id1).join("journal.json")).unwrap();

        // Revoke checks for run1, while creating a second run with a valid approved plan whose journal goes forward.
        let id2 = "wb-000000000000000000000003";
        let j2_dir = jroot.join(id2);
        std::fs::create_dir_all(j2_dir.join("new")).unwrap();
        let new_bytes = b"companion forward\n";
        std::fs::write(j2_dir.join("new/0"), new_bytes).unwrap();
        let new_hash = crate::local::journal::blob_id_file(&j2_dir.join("new/0")).unwrap();
        let mut j2 = crate::local::journal::read(&jroot.join(&id1)).unwrap();
        j2.id = id2.into();
        j2.planned_dirs.clear();
        j2.created_dirs.clear();
        let mut add_op = j2.ops.iter().find(|o| o.kind == crate::local::journal::OpKind::Add).unwrap().clone();
        add_op.path = "同伴新文件.txt".into();
        add_op.status = crate::local::journal::OpStatus::Pending;
        add_op.phase = crate::local::journal::Phase::A0;
        add_op.new_hash = Some(new_hash.expect("the companion's post blob has an id"));
        add_op.pre = None;
        add_op.post = Some("new/0".into());
        j2.ops = vec![add_op];
        crate::local::journal::write(&j2_dir, &j2).unwrap();

        // Make run1 paused by requiring check "test" while revoking "test"; make run2 require no checks (or approved) via its own plan.
        let mut run2 = run1.clone();
        run2["runId"] = json!("run_plan_fwd");
        run2["planId"] = json!("plan_fwd");
        run2["writeBack"]["id"] = json!(id2);
        run2["writeBack"]["state"] = json!("writing");
        let key = f.user.to_string_lossy().into_owned();
        run2["policy"]["approvedVerificationChecksByWorkspace"][&key] = json!([]);
        f.card("plan_fwd", json!({})).await;
        // Approve plan_fwd's card in DB to match run2.
        let sid = f.session.clone();
        let r2_save = run2.clone();
        f.state
            .db
            .call(move |conn| {
                let card = store::plan_card(conn, &sid, "plan_fwd", None).unwrap();
                let mut payload = card["planPayload"].clone();
                payload["status"] = json!("APPROVED");
                payload["runId"] = json!("run_plan_fwd");
                payload["proposedTasks"] = r2_save["tasks"].clone();
                payload["originalGoal"] = r2_save["goal"].clone();
                payload["revisionCount"] = r2_save["revisionCount"].clone();
                payload["attachmentIds"] = r2_save["attachmentIds"].clone();
                payload["disablePrerequisites"] = r2_save["disablePrerequisites"].clone();
                store::update_message(
                    conn,
                    card["id"].as_str().unwrap(),
                    store::MessagePatch { plan_payload: Some(payload), ..Default::default() },
                )
                .unwrap();
                super::runs::save_run(conn, "run_plan_fwd", &r2_save).unwrap();
                Ok(())
            })
            .await
            .unwrap();
        // Revoke "test" -> run1 pauses, run2 (needs []) goes forward!
        f.change(f.checks(json!([]))).await;

        restart(&f).await;
        // Paused journal untouched!
        assert_eq!(std::fs::read(jroot.join(&id1).join("journal.json")).unwrap(), j1_bytes, "paused journal.json touched");
        assert!(crate::local::journal::read(&jroot.join(&id1)).is_ok_and(|j| j.is_open()));
        // Companion carried forward!
        let fwd = f.run("run_plan_fwd").await.unwrap();
        assert_eq!(fwd["writeBack"]["state"], "written", "{}", fwd["writeBack"]);
        assert_eq!(read(f.user.join("同伴新文件.txt")), "companion forward\n");
        assert!(!j2_dir.exists(), "companion journal must be filed after going forward");
        // All paused files remain byte-exact equal to `half` (excluding the new companion file).
        let after_without_companion: Vec<_> = contents(&f.user).into_iter().filter(|(p, _)| p != "同伴新文件.txt").collect();
        assert_eq!(after_without_companion, half);
        f.finished().await;
    }

    // Case 3: Order reversed — companion sorts BEFORE paused id AND companion sorts AFTER paused id.
    for (tag, other_id) in [("before", "wb-000000000000000000000000"), ("after", "wb-zzzzzzzzzzzzzzzzzzzzzzzz")] {
        let f = Fixture::new(&format!("r6b2r-order-{tag}")).await;
        let (_before, half) = make_half(&f).await;
        let run1 = f.run(RUN).await.unwrap();
        let id1 = run1["writeBack"]["id"].as_str().unwrap().to_string();
        let jroot = f.mirror.parent().unwrap().join("journal");
        let j1_bytes = std::fs::read(jroot.join(&id1).join("journal.json")).unwrap();

        let other_dir = jroot.join(other_id);
        std::fs::create_dir_all(&other_dir).unwrap();
        let mut j = crate::local::journal::read(&jroot.join(&id1)).unwrap();
        j.id = other_id.into();
        j.ops.clear();
        j.planned_dirs.clear();
        j.created_dirs.clear();
        crate::local::journal::write(&other_dir, &j).unwrap();
        f.change(f.checks(json!([]))).await;

        restart(&f).await;
        assert_eq!(contents(&f.user), half, "order={tag}: user files changed");
        assert_eq!(std::fs::read(jroot.join(&id1).join("journal.json")).unwrap(), j1_bytes, "order={tag}: journal.json changed");
        assert!(crate::local::journal::read(&jroot.join(&id1)).is_ok_and(|j| j.is_open()), "order={tag}: paused journal closed");
        assert!(!other_dir.exists(), "order={tag}: companion journal should be settled and filed");
        let r1 = f.run(RUN).await.unwrap();
        assert!(r1["writeBack"]["message"].as_str().unwrap_or_default().contains("程序没有继续写回"), "order={tag}: {r1}");
        f.finished().await;
    }
}

// R6B2R Non-blocker 3: the first click on deleting a project (the preview) MUST be read-only and NOT roll back
// a paused half-written write-back; the confirmed deletion rolls it back before deleting the copy.
#[tokio::test(flavor = "multi_thread")]
async fn deletion_preview_is_read_only_and_confirmed_deletion_rolls_back_paused() {
    let f = Fixture::new("r6b2r-del-preview").await;
    f.delivered(three).await;
    let before = contents(&f.user);
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let half = contents(&f.user);
    assert_ne!(half, before);
    f.change(f.checks(json!([]))).await;
    crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();

    let run = f.run(RUN).await.unwrap();
    let paused_id = run["writeBack"]["id"].as_str().unwrap().to_string();
    let jpath = f.mirror.parent().unwrap().join("journal").join(&paused_id).join("journal.json");
    let jbytes = std::fs::read(&jpath).unwrap();

    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();

    // 1. Preview (seen=""): must NOT touch user files or paused journal!
    let check = routes::tests::told_first(&f.state, &project.id).await;
    assert!(check["digest"].as_str().is_some_and(|d| !d.is_empty()), "{check}");
    assert_eq!(contents(&f.user), half, "deletion preview must not touch user files");
    assert_eq!(std::fs::read(&jpath).unwrap(), jbytes, "deletion preview must not touch paused journal");

    // 2. Confirmed deletion (seen=<digest>): rolls back paused half-written write-back byte-exact, then deletes copy.
    routes::tests::delete_project(&f.state, &project.id).await.unwrap();
    assert_eq!(contents(&f.user), before, "confirmed deletion must restore paused half-written files byte-exact");
    assert!(work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().is_none(), "project must be removed");
    f.finished().await;
}

// R6B2R Non-blocker 2: `publish::landed` refuses another run in the same folder while a paused write-back exists,
// with the exact same `paused_half` wording as `before_sync`, without touching the paused files or journal.
#[tokio::test(flavor = "multi_thread")]
async fn landed_refuses_another_run_while_paused_with_same_message_as_before_sync() {
    let f = Fixture::new("r6b2r-landed-paused").await;
    f.delivered(three).await;
    f.faults(cut(CrashPoint::AfterOp(0)));
    let _ = f.click("publish").await.unwrap_err();
    f.faults(TestHooks::default());
    let half = contents(&f.user);
    f.change(f.checks(json!([]))).await;
    crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();

    let mut other = f.run(RUN).await.unwrap();
    other["runId"] = json!("run_other_landed");
    other["writeBack"] = Value::Null;
    let integ = candidate(&other, other["candidateSha"].as_str().unwrap()).await;
    let landing = publish::land(&f.state, &integ, &other, None, async { None }, || false).await;
    let Landing::Waiting(record) = landing else {
        panic!("expected Waiting refusal when another run is paused, got {landing:?}");
    };
    let msg = record["message"].as_str().unwrap_or_default();
    assert!(msg.contains("上次写回停在了半路") && msg.contains("程序没有继续写回"), "must match paused_half: {msg}");
    assert_eq!(contents(&f.user), half, "paused files must not be touched");
    assert_eq!(f.open_journals(), 1, "paused journal must stay open");
    f.finished().await;
}

// R6B2R Blocker 4: SQLite internal error ("内核内部错误") MUST classify as PolicyError::Unreadable,
// never as revoked; and unrelated text containing "读不出来" must not misclassify a revoked policy.
#[tokio::test(flavor = "multi_thread")]
async fn policy_error_sqlite_internal_is_unreadable_and_unrelated_text_not_misclassified() {
    use super::recovery::{PolicyError, check_policy, paused_half_for_policy};

    let f = Fixture::new("r6b2r-b4-sql").await;
    let run = f.delivered(three).await;
    let dir = crate::util::test_dir("r6b2r-b4-drop");
    let conn = crate::db::open_database(&dir).unwrap().conn;
    conn.execute("DROP TABLE app_settings", []).unwrap();
    let err = check_policy(&conn, &run).unwrap_err();
    assert_eq!(err, PolicyError::Unreadable("内核内部错误".into()), "{err:?}");
    let msg = paused_half_for_policy(&err);
    assert!(msg.contains("没能核对授权") && msg.contains("没有自动恢复") && !msg.contains("已撤销") && !msg.contains(BTN_PUBLISH), "{msg}");
    f.finished().await;
}

// R6B2R Non-blocker 1: all three previously inconsistent states agree between `publish::in_the_folder`
// and `recovery::assert_policy_of_landed_at` / `verify_landed`:
// 1) written + undo undone/writing -> NOT in folder (asks policy)
// 2) written + undo failed -> IN folder (does not ask policy)
// 3) writing/unfinished + journal carried_out on disk + undo null -> IN folder (does not ask policy)
#[tokio::test(flavor = "multi_thread")]
async fn in_the_folder_matches_land_and_assert_policy_across_all_three_states() {
    let f = Fixture::new("r6b2r-nb1-three").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    f.change(f.checks(json!([]))).await;
    let base = f.run(RUN).await.unwrap();
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let wb_id = base["writeBack"]["id"].as_str().unwrap().to_string();
    assert!(publish::is_carried_out(&f.state.data_dir, &project, &wb_id));

    // State 1: undo == undone / writing -> both ask policy (fail when revoked)
    for st in ["undone", "writing"] {
        let mut r = base.clone();
        r["writeBack"]["undo"] = json!({"id": "un-1", "state": st});
        assert!(!publish::in_the_folder(&r, |id| publish::is_carried_out(&f.state.data_dir, &project, id)));
        let (dd, r2) = (f.state.data_dir.clone(), r.clone());
        let res = f.state.db.call(move |conn| Ok(super::recovery::assert_policy_of_landed_at(&dd, conn, &r2))).await.unwrap();
        assert!(res.is_err(), "state={st} must ask policy: {res:?}");
    }

    // State 2: undo == failed -> files still in folder -> both skip policy!
    {
        let mut r = base.clone();
        r["writeBack"]["undo"] = json!({"id": "un-1", "state": "failed"});
        assert!(publish::in_the_folder(&r, |id| publish::is_carried_out(&f.state.data_dir, &project, id)));
        let (dd, r2) = (f.state.data_dir.clone(), r.clone());
        let res = f.state.db.call(move |conn| Ok(super::recovery::assert_policy_of_landed_at(&dd, conn, &r2))).await.unwrap();
        assert!(res.is_ok(), "undo.state=failed must stay in folder: {res:?}");
        assert!(super::recovery::verify_landed(&f.state, &r).await.is_ok());
    }

    // State 3: writeBack.state == "writing" / "unfinished", undo == null, journal already carried out on disk -> both skip policy!
    for st in ["writing", "unfinished"] {
        let mut r = base.clone();
        r["writeBack"]["state"] = json!(st);
        assert!(publish::in_the_folder(&r, |id| publish::is_carried_out(&f.state.data_dir, &project, id)));
        let (dd, r2) = (f.state.data_dir.clone(), r.clone());
        let res = f.state.db.call(move |conn| Ok(super::recovery::assert_policy_of_landed_at(&dd, conn, &r2))).await.unwrap();
        assert!(res.is_ok(), "state={st} with carried_out journal must skip policy: {res:?}");
        assert!(super::recovery::verify_landed(&f.state, &r).await.is_ok());
    }
    f.finished().await;
}

// Invariant 乙: the grant goes between the question of the click and the look at the journals. The run's own half
// write-back stays what it is, under its id: a start would else take it for nobody's, and put it back.
#[tokio::test(flavor = "multi_thread")]
async fn its_own_half_stays_known_when_the_grant_goes_after_the_question() {
    let s = Scene::half("r6b2r-own-half").await;
    let (half, run) = (contents(&s.f.user), s.f.run(RUN).await.unwrap());
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    let landing = publish::land(&s.f.state, &integration, &run, None, async { None }, || false).await;
    let Landing::Waiting(record) = landing else { panic!("{landing:?}") };
    assert_eq!((&record["state"], &record["id"]), (&json!("unfinished"), &run["writeBack"]["id"]), "{record}");
    let told = record["message"].as_str().unwrap();
    assert!(told.contains("上次写回停在了半路") && told.contains(BTN_END), "{told}");
    let mut stored = run.clone();
    stored["writeBack"] = record;
    s.f.state.db.call(move |conn| super::runs::save_run(conn, RUN, &stored)).await.unwrap();
    s.run_restart_steps().await;
    assert_eq!((contents(&s.f.user), s.f.open_journals()), (half, 1), "a start put it back");
    s.f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!((contents(&s.f.user), s.f.open_journals()), (s.before.clone(), 0));
    s.f.end().await;
}

// Invariant 戊: only what is open stopped halfway. One that was carried out, or never begun, before the kernel could say
// so is told as that, whatever was taken back since.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_over_or_was_never_begun_is_not_told_as_halfway() {
    let f = Fixture::new("r6b2r-over").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    f.change(f.checks(json!([]))).await;
    let (after, written) = (contents(&f.user), f.run(RUN).await.unwrap());
    let nothing = "wb-00000000000000000000beef";
    let done = written["writeBack"]["id"].as_str().unwrap();
    for (id, state) in [(done, "written"), (nothing, "failed")] {
        let mut run = written.clone();
        (run["phase"], run["writeBack"]["state"], run["writeBack"]["id"]) = (json!("REVIEWED"), json!("writing"), json!(id));
        f.state.db.call(move |conn| super::runs::save_run(conn, RUN, &run)).await.unwrap();
        crate::local::settle::recover_all(&f.state.data_dir, &f.state.db).await.unwrap();
        let record = f.run(RUN).await.unwrap()["writeBack"].clone();
        assert_eq!(record["state"], state, "{record}");
        let told = record["message"].as_str().unwrap();
        assert!(!told.contains("停在了半路") && !told.contains("这一轮已经结束"), "{told}");
        assert_eq!(contents(&f.user), after);
    }
    f.finished().await;
}

// A version of the user's that was put into the copy only now goes with it: they are asked again, and the record names
// the place the copy has once it is not deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_that_finds_the_users_own_version_asks_again() {
    use crate::local::journal::{self, JournalState, OpStatus};
    let s = Scene::half("r6b2r-del-theirs").await;
    let id = s.f.run(RUN).await.unwrap()["writeBack"]["id"].as_str().unwrap().to_string();
    let base = s.f.mirror.parent().unwrap().to_path_buf();
    let dir = base.join("journal").join(&id);
    // As a kernel leaves it that was cut off after it had put everything back, and before it said so.
    let mut over = journal::read(&dir).unwrap();
    (over.state, over.outcome) = (JournalState::RolledBack, Some("back".into()));
    over.ops.iter_mut().for_each(|op| op.status = OpStatus::RolledBack);
    over.ops[0].rescued = vec!["rescued/0-我的.txt".into()];
    std::fs::create_dir_all(dir.join("rescued")).unwrap();
    std::fs::write(dir.join("rescued/0-我的.txt"), "我改的").unwrap();
    journal::write(&dir, &over).unwrap();
    let project = work::find(&s.f.state, &s.f.user.to_string_lossy()).await.unwrap().unwrap();
    let check = routes::tests::told_first(&s.f.state, &project.id).await;
    let about = check["about"].to_string();
    assert!(about.contains("程序会先收拾它") && !about.contains("，这次删除不会动它"), "{about}");

    let refused = routes::tests::delete_project(&s.f.state, &project.id).await.expect_err("deleted");
    assert!(refused.contains("先没有删") && refused.contains(&over.ops[0].path), "{}", refused);
    let kept = base.join("history").join(&id).join("rescued/0-我的.txt");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "我改的");
    let record = s.f.run(RUN).await.unwrap()["writeBack"].to_string();
    assert!(!record.contains(".deleting") && record.contains("0-我的.txt"), "{record}");
    // Told of it, they agree.
    routes::tests::delete_project(&s.f.state, &project.id).await.unwrap_or_else(|e| panic!("{e}"));
    assert!(!kept.exists());
    s.f.end().await;
}

// ---- where the line of readers meets this one: the folder is waited for, then its readers, and then it is asked ----

/// What keeps a click from the folder.
#[derive(Clone, Copy, Debug, PartialEq)]
enum InTheWay {
    /// Somebody else who has the project.
    Lock,
    /// Somebody who reads in the copy, when the click has the project already.
    Reader,
}

impl Fixture {
    /// The click `send`, during which `change` is made: it waits, and what it waits for is over only after that.
    async fn while_it_waits<T>(&self, way: InTheWay, send: impl Future<Output = T>, change: Change) -> T {
        let folder = self.user.to_string_lossy().into_owned();
        let id = work::find(&self.state, &folder).await.unwrap().unwrap().id;
        // Only against a slow machine: the reader is gone as soon as the change is made.
        work::test_hooks::set_readers_wait(&id, HANG_GUARD);
        let (held, reading) = match way {
            InTheWay::Lock => (work::hold(&self.state, &folder).await.unwrap(), None),
            InTheWay::Reader => (None, Some(work::reading_folder_as(&self.state, &folder, work::ReaderKind::Planning).await.unwrap())),
        };
        let waits = work::test_hooks::on_wait(&id);
        let meanwhile = async {
            match &held {
                Some(held) => in_line(held).await,
                None => tokio::time::timeout(HANG_GUARD, waits).await.expect("nobody ever waited for the reader").unwrap(),
            }
            self.change(change).await;
            drop((held, reading));
        };
        let answer = tokio::join!(send, meanwhile).0;
        work::test_hooks::clear_readers_wait(&id);
        answer
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_taken_back_while_the_click_waits_for_a_reader_stops_the_write_back() {
    let f = Fixture::new("r6b2j-publish").await;
    f.delivered(three).await;
    let before = contents(&f.user);
    let refused = f.while_it_waits(InTheWay::Reader, f.click("publish"), f.checks(json!([]))).await.expect_err("written");
    assert_eq!((refused.code, refused.message.as_str()), (Some("WRITEBACK_FAILED"), REVOKED));
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    f.change(f.checks(json!(["test"]))).await;

    // "Use the member's version" waits before it is claimed.
    std::fs::write(f.user.join("说明.txt"), "用户自己改的\r\n").unwrap();
    let before = contents(&f.user);
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let seen = f.seen_of("说明.txt").await;
    let decisions = json!([{"path": "说明.txt", "choice": "useMember", "seen": seen}]);
    let click = f.click_overwrite(decisions.clone());
    let refused = f.while_it_waits(InTheWay::Reader, click, f.checks(json!([]))).await.expect_err("overwritten");
    assert!(refused.message.contains("授权已撤销"), "{}", refused.message);
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    f.change(f.checks(json!(["test"]))).await;
    f.click_overwrite(decisions).await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("granted again").await;
    f.finished().await;
}

// The end of a run by itself asks `land` in the same way.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_asked_only_once_nobody_reads_any_more() {
    let f = Fixture::new("r6b2j-order").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (asked, left) = (order.clone(), order.clone());
    let allowed = async move {
        asked.lock().unwrap().push("asked");
        Some(NotAllowed { reason: "CHECK_PERMISSION", why: "不行。".into() })
    };
    let landing = publish::land(&f.state, &integration, &run, None, allowed, || false);
    let leaves: Change = Box::new(move |_| left.lock().unwrap().push("the reader goes"));
    let landing = f.while_it_waits(InTheWay::Reader, landing, leaves).await;
    assert!(matches!(&landing, Landing::NotAllowed(_)), "{landing:?}");
    assert_eq!(*order.lock().unwrap(), ["the reader goes", "asked"]);
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "something was written");
    f.finished().await;
}

// Going on waits for the folder too, and was agreed to before that: no member starts on what was taken back meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_taken_back_while_the_click_waits_keeps_a_run_from_going_on() {
    let f = Fixture::new("r6b2j-resume").await;
    f.change(f.checks(json!(["test"]))).await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    f.leave("plan_a", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "cardBefore": null})).await;
    let other = |supervisor: &'static str| -> Change {
        Box::new(move |conn| {
            conn.execute("UPDATE sessions SET supervisor_agent_id = ?1", [supervisor]).unwrap();
        })
    };
    for way in [InTheWay::Reader, InTheWay::Lock] {
        let cases: [(Change, &str, Change); 3] = [
            (f.checks(json!([])), "授权已撤销", f.checks(json!(["test"]))),
            (Box::new(damaged), "", f.checks(json!(["test"]))),
            (other("codex"), "原方案、主控或工作区无法核对", other("claude")),
        ];
        for (change, why, undone) in cases {
            let refused = f.while_it_waits(way, f.click("resume"), change).await.expect_err("went on").message;
            assert!(refused.contains(why), "{way:?}: {refused}");
            assert!(f.state.orchestrator.registry().all().is_empty(), "{way:?}: {why}: it works");
            let now = f.run(RUN).await.unwrap();
            assert_eq!(now["phase"], "INTERRUPTED", "{way:?}: {now}");
            f.change(undone).await;
        }
    }
    // Put right, the same click goes on.
    f.click("resume").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

// What is half in the folder, or in it in full, is not told as a folder that was not changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_reader_who_stays_makes_nobody_say_that_the_folder_was_not_changed() {
    let (half, _) = half_and_refused("r6b2j-half").await;
    half.change(half.checks(json!(["test"]))).await;
    for f in [half, behind("r6b2j-behind").await] {
        let folder = f.user.to_string_lossy().into_owned();
        let id = work::find(&f.state, &folder).await.unwrap().unwrap().id;
        let was = contents(&f.user);
        work::test_hooks::set_readers_wait(&id, Duration::from_millis(50));
        let reading = work::reading_folder_as(&f.state, &folder, work::ReaderKind::Planning).await.unwrap();
        let refused = f.click("publish").await.expect_err("somebody reads").message;
        assert!(refused.contains("正在规划") && refused.contains("这次没有动你的文件夹"), "{refused}");
        assert!(!refused.contains("你的文件夹没有改动") && !refused.contains("保持原样"), "{refused}");
        assert_eq!(contents(&f.user), was);
        drop(reading);
        work::test_hooks::clear_readers_wait(&id);
        f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
        f.assert_written("nobody reads").await;
        f.finished().await;
    }
}

// ---- what starts without anybody's click, and waited before it did ----

/// Whether the user wants to be asked first.
fn asks_first(yes: bool) -> Change {
    Box::new(move |conn| {
        conn.execute("UPDATE sessions SET require_plan_approval = ?1", [yes]).unwrap();
    })
}

/// Codex, whom the task names, takes nothing the dispatcher gives out by itself; claude may lead and review.
fn nobody_by_itself(conn: &mut Connection) {
    let org::store::Org { revision, mut draft, .. } = org::store::load(conn).unwrap();
    draft.enforced = true;
    draft.positions.iter_mut().for_each(|p| p.grants.auto_dispatch = false);
    draft.positions[0].grants.can_supervise = true;
    draft.positions[0].grants.can_review = true;
    let seat = |id: &str, position: usize| {
        json!({"agentId": id, "positionId": draft.positions[position].id, "departmentId": null, "reportsTo": null,
            "personalDuty": "", "limits": {}})
    };
    let last = draft.positions.len() - 1;
    draft.members = [("claude", 0), ("codex", last)].map(|(id, at)| serde_json::from_value(seat(id, at)).unwrap()).into();
    assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
}

impl Fixture {
    async fn propose(&self) {
        super::plans::propose_for_test(&self.state, &self.session, "m_user", vec![super::local_run_tests::task()]).await.unwrap();
    }

    async fn all_messages(&self) -> Vec<Value> {
        let sid = self.session.clone();
        self.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap()
    }

    async fn session_says(&self) -> Value {
        let sid = self.session.clone();
        self.state.db.call(move |conn| crate::repo::get_session(conn, &sid)).await.unwrap().unwrap()["planStatus"].clone()
    }

    /// Runs on record, threads of members, and runs that work.
    async fn begun(&self) -> (usize, i64, usize) {
        let counts = self.state.db.call(|conn| {
            let threads = conn.query_row("SELECT count(*) FROM thread_nodes", [], |r| r.get(0))?;
            Ok((crate::repo::list_managed_runs(conn, None)?.len(), threads))
        });
        let (runs, threads) = counts.await.unwrap();
        (runs, threads, self.state.orchestrator.registry().all().len())
    }
}

/// A card without what differs from one plan to the next.
fn bare(card: &Value) -> Value {
    let mut card = card.clone();
    for key in ["id", "timestamp"] {
        card.as_object_mut().unwrap().remove(key);
    }
    assert!(card["planPayload"].as_object_mut().unwrap().remove("planId").is_some(), "{card}");
    card
}

// A plan that needs no approval waits for the folder too. "Ask me first", switched on meanwhile, counts: the plan is the
// card it would have been, and nobody was started.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_starts_by_itself_is_a_card_once_the_user_wants_to_be_asked() {
    for way in [InTheWay::Lock, InTheWay::Reader] {
        let f = Fixture::new("r6b2k-asked").await;
        f.propose().await;
        let (asked, status) = (f.all_messages().await, f.session_says().await);
        assert_eq!((&asked.last().unwrap()["type"], asked.len()), (&json!("PLAN_APPROVAL_CARD"), 2));

        f.change(asks_first(false)).await;
        f.while_it_waits(way, f.propose(), asks_first(true)).await;
        assert_eq!(f.begun().await, (0, 0, 0), "{way:?}: somebody was started");
        let now = f.all_messages().await;
        assert_eq!(now.len(), 3, "{way:?}: {now:?}");
        let card = now.iter().find(|m| m["planPayload"].is_object() && m["id"] != asked[1]["id"]).unwrap();
        assert_eq!(bare(card), bare(&asked[1]), "{way:?}");
        assert_eq!(f.session_says().await, status, "{way:?}");
        // Nothing is lost: a click begins it.
        let plan = card["planPayload"]["planId"].as_str().unwrap();
        f.approve(plan).await.unwrap_or_else(|e| panic!("{way:?}: {e}"));
        assert_eq!(f.run(&format!("run_{plan}")).await.unwrap()["phase"], "RUNNING", "{way:?}");
        f.end().await;
    }
}

// The database may be what it waits for, after everything was asked. The other way round nothing begins by itself: who
// was to be asked when the plan was made is asked.
#[tokio::test(flavor = "multi_thread")]
async fn the_switch_counts_as_it_is_when_the_plan_is_stored_and_never_begins_a_card() {
    for (before, after) in [(false, true), (true, false)] {
        let f = Fixture::new("r6b2k-stored").await;
        f.change(asks_first(before)).await;
        let (reached, seen) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), std::sync::atomic::Ordering::SeqCst);
        let here = reached.clone();
        super::mention::test_hook::arm(&format!("plan_stored:{}", f.session), move |state| async move {
            let flip = state.db.call(move |conn| {
                asks_first(after)(conn);
                Ok(())
            });
            flip.await.unwrap();
            here.store(true, seen);
        });
        f.propose().await;
        assert!(reached.load(seen), "{before} -> {after}");
        assert_eq!(f.begun().await, (0, 0, 0), "{before} -> {after}: somebody was started");
        let card = f.all_messages().await.pop().unwrap();
        assert_eq!((&card["type"], &card["planPayload"]["status"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING")), "{card}");
        assert!(card["planPayload"]["runId"].is_null(), "{card}");
        f.end().await;
    }
}

// Who may take a task without being named was asked before the wait as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_nobody_may_take_any_more_is_a_card_with_the_reason() {
    for way in [InTheWay::Lock, InTheWay::Reader] {
        let f = Fixture::new("r6b2k-barred").await;
        f.change(asks_first(false)).await;
        f.while_it_waits(way, f.propose(), Box::new(nobody_by_itself)).await;
        assert_eq!(f.begun().await, (0, 0, 0), "{way:?}: somebody was started");
        let now = f.all_messages().await;
        let card = now.iter().find(|m| m["planPayload"].is_object()).unwrap();
        assert_eq!((&card["type"], &card["planPayload"]["status"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING")), "{card}");
        let told = now.iter().find(|m| m["type"] == "SYSTEM_EVENT").unwrap_or_else(|| panic!("{way:?}: {now:?}"));
        let told = told["content"].as_str().unwrap();
        assert!(told.starts_with("方案没有自动开始，留在方案卡上等你批准。“改说明”："), "{told}");
        f.end().await;
    }
}

// The supervisor's own `dispatch_worker` asks the same two things, and waits for the folder after that.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervisors_tool_sends_nobody_once_the_user_wants_to_be_asked() {
    let f = Fixture::new("r6b2k-mcp").await;
    let args = json!({"agent_id": "codex", "task_title": "改说明", "execution_spec": "改 说明.txt", "target_files": ["说明.txt"]});
    let send = || crate::mcp::tools::dispatch_worker(&f.state, &args, &f.session);
    let first = send().await.unwrap_err();
    assert_eq!(first.message, "当前会话要求先提出方案并由用户确认");
    f.change(asks_first(false)).await;
    let refused = f.while_it_waits(InTheWay::Lock, send(), asks_first(true)).await.expect_err("somebody was sent");
    assert_eq!((refused.code, &refused.message), (first.code, &first.message));
    assert_eq!(f.begun().await, (0, 0, 0), "somebody was started");

    // A scheduled task began to plan meanwhile.
    f.change(asks_first(false)).await;
    let planning = |open: i64| -> Change {
        Box::new(move |conn| {
            conn.execute("UPDATE messages SET planning_open = ?1 WHERE id = 'm_user'", [open]).unwrap();
        })
    };
    let refused = f.while_it_waits(InTheWay::Lock, send(), planning(1)).await.expect_err("somebody was sent");
    assert_eq!(refused.code, Some("SCHEDULED_TURN_NEEDS_APPROVAL"), "{}", refused.message);
    assert_eq!(f.begun().await, (0, 0, 0), "somebody was started");

    // The last moment before the run is registered.
    f.change(planning(0)).await;
    super::mention::test_hook::arm(&format!("dispatch_registers:{}", f.session), |state| async move {
        let flip = state.db.call(|conn| {
            asks_first(true)(conn);
            Ok(())
        });
        flip.await.unwrap();
    });
    let refused = send().await.expect_err("somebody was sent");
    assert_eq!((refused.code, &refused.message), (first.code, &first.message));
    assert_eq!(f.begun().await, (0, 0, 0), "somebody was started");

    f.change(asks_first(false)).await;
    f.while_it_waits(InTheWay::Lock, send(), Box::new(|_| ())).await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(f.begun().await, (1, 1, 1));
    f.end().await;
}

// Another process writes for so long that the start cannot be stored. It may go on without that, but not past the user.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervisors_tool_asks_even_when_the_start_cannot_be_stored() {
    let f = Fixture::new("r6b2k-mcp-busy").await;
    f.change(asks_first(false)).await;
    let (path, writes) = (f.data.join("history.db"), Arc::new(std::sync::Mutex::new(None)));
    let keeps = writes.clone();
    super::mention::test_hook::arm(&format!("dispatch_registers:{}", f.session), move |state| async move {
        let flip = state.db.call(|conn| {
            asks_first(true)(conn);
            Ok(())
        });
        flip.await.unwrap();
        let other = Connection::open(path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        *keeps.lock().unwrap() = Some(other);
    });
    let args = json!({"agent_id": "codex", "task_title": "改说明", "execution_spec": "改 说明.txt", "target_files": ["说明.txt"]});
    let refused = crate::mcp::tools::dispatch_worker(&f.state, &args, &f.session).await.expect_err("somebody was sent");
    assert!(writes.lock().unwrap().take().is_some(), "nobody wrote meanwhile");
    assert_eq!(refused.message, "当前会话要求先提出方案并由用户确认");
    assert_eq!(f.begun().await, (0, 0, 0), "somebody was started");
    f.end().await;
}

// What cannot be read is no leave: nobody is sent, whether the start can be stored or not.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervisors_tool_sends_nobody_when_it_cannot_be_read_whether_to_ask() {
    for busy in [false, true] {
        let f = Fixture::new("r6b2l-unread").await;
        f.change(asks_first(false)).await;
        let (path, writes) = (f.data.join("history.db"), Arc::new(std::sync::Mutex::new(None)));
        let keeps = writes.clone();
        super::mention::test_hook::arm(&format!("dispatch_registers:{}", f.session), move |state| async move {
            let gone = state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE sessions RENAME TO sessions_gone")?));
            gone.await.unwrap();
            if busy {
                let other = Connection::open(path).unwrap();
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                *keeps.lock().unwrap() = Some(other);
            }
        });
        let args = json!({"agent_id": "codex", "task_title": "改说明", "execution_spec": "改 说明.txt", "target_files": ["说明.txt"]});
        let refused = crate::mcp::tools::dispatch_worker(&f.state, &args, &f.session).await.expect_err("somebody was sent");
        assert_eq!(writes.lock().unwrap().take().is_some(), busy);
        f.change(Box::new(|conn| conn.execute_batch("ALTER TABLE sessions_gone RENAME TO sessions").unwrap())).await;
        assert_eq!(refused.code, Some("DISPATCH_NOT_CHECKED"), "busy {busy}: {refused:?}");
        assert!(refused.message.contains("没能核对要不要先由用户确认，没有派工"), "busy {busy}: {refused:?}");
        assert_eq!(f.begun().await, (0, 0, 0), "busy {busy}: somebody was started");
        f.end().await;
    }
}

// The position of who leads is asked where the run is registered, after the wait: what was claimed for the click is given
// back whole, and the same click goes on once it is put right.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_supervisor_may_not_review_it_any_more_stays_as_it_was() {
    let f = Fixture::new("r6b2k-refused").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    f.leave("plan_a", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "cardBefore": null})).await;
    let record = async || {
        let mut run = f.run(RUN).await.unwrap();
        // What is not there reads as null.
        run.as_object_mut().unwrap().retain(|key, value| !["revision", "updatedAt"].contains(&key.as_str()) && !value.is_null());
        run
    };
    let (before, threads) = (record().await, f.begun().await);
    for way in [InTheWay::Reader, InTheWay::Lock] {
        let refused = f.while_it_waits(way, f.click("resume"), Box::new(narrowed)).await.expect_err("went on").message;
        assert!(refused.starts_with("没有派工：这一轮做完要由主控复核"), "{way:?}: {refused}");
        assert_eq!((record().await, f.begun().await), (before.clone(), threads), "{way:?}");
        f.change(Box::new(limits_off)).await;
    }
    f.click("resume").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

#[path = "ask_again_accepted_tests.rs"]
mod accepted;
