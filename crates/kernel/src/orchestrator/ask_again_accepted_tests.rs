//! The fourth check of R6B2K left these: what is asked again after a wait, and who leads when a plan that waited is to
//! begin (SUPSWAP). A child of `ask_again_tests`, whose file has no room for more.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use super::super::mention::test_hook;
use super::*;

/// `change` is made when `key` is reached; the flag says that it was.
fn at(key: String, change: Change) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let here = flag.clone();
    test_hook::arm(&key, move |state| async move {
        let done = state.db.call(move |conn| {
            change(conn);
            Ok(())
        });
        done.await.unwrap();
        here.store(true, SeqCst);
    });
    flag
}

fn rename(from: &'static str, to: &'static str) -> Change {
    Box::new(move |conn| conn.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}")).unwrap())
}

fn led_by(who: &'static str) -> Change {
    Box::new(move |conn| {
        conn.execute("UPDATE sessions SET supervisor_agent_id = ?1", [who]).unwrap();
    })
}

// The session says that a plan waits, whatever it said before.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_waits_for_the_card_that_was_to_begin() {
    let f = Fixture::new("acc-status").await;
    f.change(asks_first(false)).await;
    f.change(Box::new(|conn| {
        conn.execute("UPDATE sessions SET plan_status = 'PLANNING'", []).unwrap();
    }))
    .await;
    let hit = at(format!("plan_stored:{}", f.session), asks_first(true));
    f.propose().await;
    assert!(hit.load(SeqCst));
    assert_eq!(f.session_says().await, "AWAITING_PLAN_APPROVAL");
    f.end().await;
}

// A review by the program of a member that was agreed to, and taken back since.
#[test]
fn a_review_grant_taken_back_is_taken_back() {
    let with = |on: bool| json!({"approvedVerificationChecksByWorkspace": {"w": ["test"]}, "cliReviewByWorkspace": {"w": on}});
    let run = json!({"workspaceKey": "w", "policy": with(true)});
    assert!(super::super::recovery_policy::policy_stands(&run, &with(true)).is_ok());
    assert!(super::super::recovery_policy::policy_stands(&run, &with(false)).is_err());
}

// A click on "go on" whose approval cannot be read after the wait starts nobody.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_cannot_be_read_after_the_wait_is_no_approval() {
    let f = Fixture::new("acc-unread-resume").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    f.leave("plan_a", json!({"phase": "INTERRUPTED", "interruptedPhase": "RUNNING", "cardBefore": null})).await;
    let threads = f.begun().await;
    for way in [InTheWay::Lock, InTheWay::Reader] {
        let told = f.while_it_waits(way, f.click("resume"), rename("messages", "messages_gone")).await;
        f.change(rename("messages_gone", "messages")).await;
        let refused = told.expect_err("went on").message;
        assert!(refused.contains("读取这一轮的记录"), "{way:?}: {refused}");
        assert_eq!(f.begun().await, threads, "{way:?}");
    }
    f.end().await;
}

// The plan of one supervisor, and another who leads once the folder is free.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_whose_author_leads_no_more_after_the_wait_begins_nothing() {
    for way in [InTheWay::Lock, InTheWay::Reader] {
        // It begins by itself. A reader keeps a plan from the folder as well.
        let f = Fixture::new("swap-itself").await;
        f.change(asks_first(false)).await;
        f.while_it_waits(way, f.propose(), led_by("gemini")).await;
        assert_eq!(f.begun().await, (0, 0, 0), "{way:?}");
        let all = f.all_messages().await;
        let card = all.iter().find(|m| m["planPayload"].is_object()).unwrap();
        assert_eq!(
            (&card["type"], &card["senderId"], &card["planPayload"]["status"]),
            (&json!("PLAN_APPROVAL_CARD"), &json!("claude"), &json!("PENDING")),
            "{way:?}"
        );
        let told: Vec<&str> = all.iter().filter(|m| m["senderName"] == "派工").filter_map(|m| m["content"].as_str()).collect();
        assert!(told.len() == 1 && told[0].contains("写的，现在的主控是"), "{way:?}: {told:?}");
        f.end().await;

        // The user approved its card.
        let f = Fixture::new("swap-approve").await;
        f.card("plan_a", json!({})).await;
        let files = contents(&f.user);
        let refused = f.while_it_waits(way, f.approve("plan_a"), led_by("gemini")).await.expect_err("started");
        assert!(refused.starts_with("没有派工：这份方案是") && refused.contains("提出修改意见"), "{way:?}: {refused}");
        assert_eq!((f.begun().await, contents(&f.user)), ((0, 0, 0), files), "{way:?}");
        assert_eq!(f.plan("plan_a").await["status"], "PENDING", "{way:?}");
        // The way back that is told is one.
        f.change(led_by("claude")).await;
        f.approve("plan_a").await.unwrap();
        assert_eq!(f.run(RUN).await.unwrap()["phase"], "RUNNING", "{way:?}");
        f.end().await;
    }
}
