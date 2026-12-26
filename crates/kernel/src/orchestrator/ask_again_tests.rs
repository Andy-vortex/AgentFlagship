//! What the user takes back while their click on "write back" stands in line for the folder, and what a start
//! ends without asking (`still_allowed`). The end of a run by itself is in `review_gate_tests.rs`.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::local_guard_tests::candidate;
use super::local_publish_tests::{RUN, contents, read, three};
use super::local_run_tests::Fixture;
use super::local_settle_tests::cut;
use super::routing::POLICY_KEY;
use super::still_allowed::NotAllowed;
use super::store;
use crate::error::ApiError;
use crate::local::publish::{self, Landing};
use crate::local::work::{self, Hold};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::org;

/// Only against a test that hangs; it says nothing about how fast anything is. A whole review, with its checks
/// in processes of their own, may come before what is waited for.
pub(crate) const HANG_GUARD: Duration = Duration::from_secs(180);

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
fn narrowed(conn: &mut Connection) {
    let org::store::Org { revision, mut draft, .. } = org::store::load(conn).unwrap();
    draft.enforced = true;
    draft.positions[0].grants.can_supervise = false;
    draft.positions[0].grants.can_review = false;
    let seat = json!({"agentId": "claude", "positionId": draft.positions[0].id, "departmentId": null, "reportsTo": null,
        "personalDuty": "", "limits": {}});
    draft.members = vec![serde_json::from_value(seat).unwrap()];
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
    let f = Fixture::new("r6b-order").await;
    let run = f.delivered(three).await;
    let before = contents(&f.user);
    let integration = candidate(&run, run["candidateSha"].as_str().unwrap()).await;
    let order = std::sync::Mutex::new(Vec::new());
    let allowed = async {
        let free = work::turn(&f.mirror).try_lock().is_ok();
        order.lock().unwrap().push(if free { "asked without the lock" } else { "asked" });
        Some(NotAllowed { reason: "CHECK_PERMISSION", why: "不行。".into() })
    };
    let landing = publish::land(&f.state, &integration, &run, false, allowed, || {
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
    let f = Fixture::new("r6b-click").await;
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

// Positions bind members. The click is the user's own act.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_does_not_stop_the_users_own_write_back() {
    let f = Fixture::new("r6b-position").await;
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
    assert!(told.contains("结束这一轮") && !told.contains("保持原样"), "{told}");
    // The recovery list says the same, and offers the way out.
    let shown = f.preview().await;
    assert_eq!((&shown["phase"], &shown["actions"]), (&json!("REVIEWED"), &json!(["end"])), "{shown}");
    assert_eq!((&shown["writeBack"]["state"], &shown["writeBack"]["message"]), (&json!("unfinished"), &json!(told)), "{shown}");
    assert_eq!(f.run(RUN).await.unwrap()["writeBack"]["id"], id, "forgot whose journal it is");
    (f, before)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_written_run_that_is_refused_keeps_every_way_on() {
    let (f, before) = half_and_refused("r6b-half-end").await;
    f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!((contents(&f.user), f.open_journals()), (before, 0), "not put back");
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "ENDED");
    f.finished().await;

    let (f, _) = half_and_refused("r6b-half-on").await;
    f.change(f.checks(json!(["test"]))).await;
    f.click("publish").await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("granted again").await;
    f.finished().await;

    // As it was told: a start ends what was begun.
    let (f, _) = half_and_refused("r6b-half-start").await;
    f.restart().await;
    f.assert_written("started again").await;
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
async fn a_start_asks_nobody_about_a_write_back_that_was_begun() {
    let f = behind("r6b-start-behind").await;
    f.change(f.checks(json!([]))).await;
    f.change(Box::new(narrowed)).await;
    f.restart().await;
    f.assert_written("behind").await;
    assert!(f.said("已写回你的文件夹").await);
    f.finished().await;

    let f = Fixture::new("r6b-start-half").await;
    f.delivered(three).await;
    f.faults(cut(CrashPoint::AfterOp(1)));
    f.click("publish").await.unwrap_err();
    f.change(f.checks(json!([]))).await;
    f.change(Box::new(narrowed)).await;
    f.restart().await;
    f.assert_written("half").await;
    f.finished().await;
}

// "Not written" would be untrue.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_is_in_the_folder_is_not_refused_any_more() {
    let f = behind("r6b-behind").await;
    f.click_in_line("publish", f.checks(json!([]))).await.unwrap_or_else(|e| panic!("{}", e.message));
    f.assert_written("behind").await;
    f.finished().await;
}
