//! A delivery whose member stopped at its account's limit (O3-F2-R): nothing uses it without the user's click,
//! and the user reads first that it may be half of it. The whole ways are in `flow-unfinished.test.ts` of the
//! conformance suite; here is what it cannot bring about from outside.

use serde_json::{Value, json};

use super::delivery::{held, may_check_target, project, reviewer_notes, unfinished};
use super::recovery_matrix_tests::{Fixture, Point, RUN_ID, recovery_request};
use super::{recovery_ops, shown};

const WHY: &str = "成员没有正常做完就停了，交付可能不完整：Claude 的用量到了上限。";

fn attempt(task: &str, thread: &str, unfinished: Option<&str>) -> Value {
    let mut a = json!({"taskId": task, "threadId": thread, "receipt": "PASSED"});
    if let Some(why) = unfinished {
        a["unfinished"] = json!(why);
    }
    a
}

#[test]
fn a_task_counts_by_its_last_attempt() {
    let tasks = [json!({"id": "a", "title": "写入 a.txt"}), json!({"id": "b", "title": "写入 b.txt"})];
    let told = |attempts: &[Value]| unfinished(&tasks, attempts);
    let cut = attempt("a", "t1", Some(WHY));
    assert_eq!(told(&[cut.clone(), attempt("b", "t2", None)]), Some(format!("⚠️ “写入 a.txt”：{WHY}")));
    assert_eq!(told(&[cut.clone(), attempt("a", "t1", None)]), None, "done again, and to its end");
    let mut sent_back = cut.clone();
    sent_back["invalidated"] = json!(true);
    assert_eq!(told(&[sent_back]), None, "it is not in the result any more");
    let both = [cut, attempt("b", "t2", Some(WHY))];
    assert_eq!(told(&both).unwrap().lines().count(), 2);
    let notes = reviewer_notes(&tasks, &both);
    assert_eq!((notes.len(), &notes[0]["taskId"]), (2, &json!("a")));
    assert!(notes[0]["note"].as_str().unwrap().contains("可能不完整"));
    // Runs that nobody may merge by themselves anyway (a direct mention, the MCP tool) stay out of the recovery list.
    for (auto, waits) in [(true, true), (false, false)] {
        let run = json!({"allowAutoPublish": auto, "attempts": both, "phase": "REVIEWED", "candidateSha": "c"});
        assert_eq!((held(&run), may_check_target(&run)), (waits, waits));
    }
    // The receipt may be kept offline: the tasks, and nothing of what the CLI said.
    let receipt = project(&json!({"tasks": tasks, "attempts": both, "phase": "REVIEWED"}));
    assert_eq!(receipt["unfinished"], json!(["a", "b"]));
    assert!(!receipt.to_string().contains("用量"), "{receipt}");
}

/// Work done on top of a delivery that may be half of it is judged with that in view, however far down it is.
#[test]
fn the_reviewer_is_told_what_rests_on_a_delivery_that_may_be_half_of_it() {
    let tasks = [
        json!({"id": "a"}),
        json!({"id": "b", "dependsOn": ["a"]}),
        json!({"id": "c", "dependsOn": ["b"]}),
        json!({"id": "d", "dependsOn": []}),
    ];
    let whole = |id: &str| attempt(id, id, None);
    let notes = |attempts: &[Value]| -> Vec<(String, bool)> {
        let of = |n: &Value| (n["taskId"].as_str().unwrap().into(), n["note"].as_str().unwrap().contains("前置任务可能没做完"));
        reviewer_notes(&tasks, attempts).iter().map(of).collect()
    };
    let cut = |id: &str| attempt(id, id, Some(WHY));
    let told = |all: &[(&str, bool)]| all.iter().map(|(id, rests)| (id.to_string(), *rests)).collect::<Vec<_>>();
    assert_eq!(notes(&[cut("a"), whole("b"), whole("c"), whole("d")]), told(&[("a", false), ("b", true), ("c", true)]));
    assert_eq!(notes(&[cut("a"), cut("b"), whole("c"), whole("d")]), told(&[("a", false), ("b", false), ("c", true)]), "each once");
    assert_eq!(notes(&[whole("a"), whole("b"), whole("c"), cut("d")]), told(&[("d", false)]));
    assert!(notes(&[whole("a"), whole("b")]).is_empty());
}

/// The kernel went away in the middle of a merge the user had clicked on: the second click is told too.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_cut_off_by_a_restart_asks_again_with_the_same_words() {
    let mut f = Fixture::setup(Point::Reviewing, true).await;
    let mut run = f.snapshot().await;
    let sha = run["candidateSha"].clone();
    run["phase"] = json!("PUBLISHING");
    run["publishIntent"] = sha.clone();
    run["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["已验收"]});
    run["attempts"][0]["unfinished"] = json!(WHY);
    f.save_snapshot(&run).await;
    let state = f.restart().await;
    assert_eq!((json!(f.head()), &f.snapshot().await["phase"]), (json!(f.baseline), &json!("INTERRUPTED")), "a start merges nothing");

    let preview = f.preview(&state).await;
    assert!(preview["actions"].as_array().unwrap().contains(&json!("publish")), "{preview}");
    assert!(preview["reason"].as_str().unwrap().contains(WHY) && preview["unfinished"].as_str().unwrap().contains(WHY), "{preview}");
    recovery_ops::confirm(&state, &f.session_id, RUN_ID, &recovery_request(&preview, "publish")).await.unwrap();
    assert_eq!((json!(f.head()), &f.snapshot().await["phase"]), (sha, &json!("PUBLISHED")), "the user's click still merges it");
    let messages = f.messages().await;
    let last = messages.iter().rfind(|m| m["type"] == "EXECUTION_FEEDBACK").unwrap();
    assert!(last["content"].as_str().unwrap().contains("可能没做完"), "{last}");
    f.shutdown_current().await;
}

/// The same for a write-back into the user's own folder that had not begun.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_cut_off_by_a_restart_asks_again_with_the_same_words() {
    let mut f = Fixture::setup(Point::Reviewing, true).await;
    let mut run = f.snapshot().await;
    let sha = run["candidateSha"].clone();
    run["phase"] = json!("PUBLISHING");
    run["targetKind"] = json!(crate::local::work::LOCAL_FOLDER);
    run["publishIntent"] = sha.clone();
    run["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["已验收"]});
    run["attempts"][0]["unfinished"] = json!(WHY);
    f.save_snapshot(&run).await;
    let state = f.restart().await;
    assert_eq!((f.head(), &f.snapshot().await["phase"]), (f.baseline.clone(), &json!("REVIEWED")), "a start writes nothing");
    let preview = f.preview(&state).await;
    assert!(preview["actions"].as_array().unwrap().contains(&json!("publish")), "{preview}");
    assert!(preview["reason"].as_str().unwrap().contains(WHY) && preview["unfinished"].as_str().unwrap().contains(WHY), "{preview}");
    f.shutdown_current().await;
}

/// A click on "write back" from a card that did not say it is none.
#[tokio::test]
async fn the_yes_to_a_write_back_covers_that_it_may_be_half_of_it() {
    let (_dir, state) = super::exit_confirm::test_state("unfinished-shown");
    let run = json!({"sessionId": "s", "runId": "r", "goal": "g", "attempts": [attempt("a", "t1", None)], "tasks": []});
    let mut cut = run.clone();
    cut["attempts"][0]["unfinished"] = json!(WHY);
    state
        .db
        .call(move |conn| {
            let before = shown::write_back(conn, &run)?;
            assert!(shown::check_write_back(conn, &run, Some(&before)).is_ok());
            assert!(shown::check_write_back(conn, &cut, Some(&before)).is_err());
            Ok(())
        })
        .await
        .unwrap();
}
