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

// ---- half written and taken back: what each way on does, step by step ----

/// A write-back that stopped after its first file, whose check the user took back since; an older result of
/// another run is in the folder in full. Tells what every step does (`--nocapture` shows it).
struct Scene {
    f: Fixture,
    before: Vec<(String, Vec<u8>)>,
    told: usize,
}

impl Scene {
    async fn half(label: &str) -> Scene {
        let f = Fixture::new(label).await;
        f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("早先.txt"), "早先的\n").unwrap()).await;
        f.click_on("run_plan_b", "publish").await.unwrap_or_else(|e| panic!("{}", e.message));
        f.delivered(three).await;
        let before = contents(&f.user);
        f.faults(cut(CrashPoint::AfterOp(0)));
        let stopped = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        let mut scene = Scene { f, before, told: 0 };
        scene.step("写回停在半路", &stopped.message).await;
        scene.f.change(scene.f.checks(json!([]))).await;
        scene.step("撤掉授权", "").await;
        scene
    }

    /// The files of the member that are in the folder, of the three there are.
    fn written(&self) -> usize {
        let now = contents(&self.f.user);
        let had = |all: &[(String, Vec<u8>)], name: &str| all.iter().find(|(path, _)| path == name).map(|(_, bytes)| bytes.clone());
        ["说明.txt", "新/里/页.txt", "别的.txt"].iter().filter(|name| had(&now, name) != had(&self.before, name)).count()
    }

    async fn step(&mut self, what: &str, answer: &str) -> Value {
        let (run, shown, sid) = (self.f.run(RUN).await.unwrap(), self.f.preview().await, self.f.session.clone());
        let messages = self.f.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
        let said: Vec<&str> = messages[self.told.min(messages.len())..].iter().filter_map(|m| m["content"].as_str()).collect();
        println!(
            "[现场] {what}\n  回答：{answer}\n  阶段：{} 写回：{} 恢复区能点：{} 说明：{}\n  写进文件夹的：{} / 3，没收尾的日志：{}\n  恢复区的话：{}\n  会话里新说的：{said:?}",
            run["phase"],
            run["writeBack"]["state"],
            shown["actions"],
            shown["reason"],
            self.written(),
            self.f.open_journals(),
            shown["writeBack"]["message"]
        );
        self.told = messages.len();
        run
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn half_written_and_taken_back_waits_for_the_user_while_the_kernel_runs() {
    let mut s = Scene::half("r6b-scene-stays").await;
    assert_eq!((s.written(), s.f.open_journals()), (1, 1));
    // Whatever else the user does here leaves it as it is.
    let publish = s.f.click("publish").await.expect_err("written");
    s.step("再点写回", &publish.message).await;
    let folder = s.f.user.to_string_lossy().into_owned();
    let project = work::find(&s.f.state, &folder).await.unwrap().unwrap();
    let Err(refresh) = work::claim(&s.f.state, &project, false).await else { panic!("refreshed") };
    s.step("刷新文件夹", &refresh.message).await;
    let older = s.f.run("run_plan_b").await.unwrap();
    let input = json!({"revision": older["revision"], "writeBackId": older["writeBack"]["id"]});
    let undo = super::recovery_ops::undo_write_back(&s.f.state, &s.f.session, "run_plan_b", &input).await.unwrap_err();
    s.step("撤销更早的那次写回", &undo).await;
    s.f.card("plan_c", json!({})).await;
    let next = s.f.approve("plan_c").await.unwrap_err();
    let run = s.step("批准下一个方案", &next).await;
    assert_eq!((&run["phase"], s.written(), s.f.open_journals()), (&json!("REVIEWED"), 1, 1), "{run}");
    assert_eq!(s.f.preview().await["actions"], json!(["end"]));
    s.f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    let run = s.step("结束这一轮", "").await;
    assert_eq!((&run["phase"], contents(&s.f.user), s.f.open_journals()), (&json!("ENDED"), s.before.clone(), 0), "{run}");
    s.f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn half_written_and_taken_back_is_carried_through_by_a_start() {
    let mut s = Scene::half("r6b-scene-start").await;
    assert_eq!((s.written(), s.f.open_journals()), (1, 1));
    crate::local::settle::recover_all(&s.f.state.data_dir, &s.f.state.db).await.unwrap();
    let run = s.step("重启，第一步：收拾日志", "").await;
    assert_eq!((&run["phase"], s.written(), s.f.open_journals()), (&json!("REVIEWED"), 3, 0), "{run}");
    s.f.state.db.call(super::runs::recover).await.unwrap();
    s.step("重启，第二步：标出被打断的", "").await;
    super::recovery_ops::reconcile(&s.f.state).await;
    let run = s.step("重启，第三步：副本跟上、收尾", "").await;
    assert_eq!((&run["phase"], s.written()), (&json!("PUBLISHED"), 3), "{run}");
    s.f.undo().await.unwrap();
    s.step("用户撤销这次写回", "").await;
    assert_eq!(contents(&s.f.user), s.before, "not put back");
    s.f.end().await;
}
