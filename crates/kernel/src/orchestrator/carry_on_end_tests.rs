//! How a "go on" may end: with a new delivery that passed its review, or with the run as it was before the click.
//! The user clicks once, so nobody is started twice, and what could be merged before can be merged after.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::recovery_matrix_tests::{Fixture, Point, git};
use super::tests::{WHY, click, ended, has, script, started, waiting};
use super::*;
use crate::server::Shared;

fn reviews(f: &Fixture) -> usize {
    f.stub_calls().iter().filter(|c| c["event"] == "review").count()
}

/// All that a yes to the merge rests on, and what the user can do with the run.
fn stands(run: &Value) -> Value {
    let keys = [
        "phase",
        "settled",
        "resumed",
        "candidateSha",
        "candidateBranch",
        "candidatePath",
        "review",
        "coverage",
        "preflight",
        "publishIntent",
        "blockReason",
        "taskThreads",
        "threadIds",
        "lockedAgentIds",
        "routes",
    ];
    Value::Object(keys.iter().map(|k| (k.to_string(), run[*k].clone())).collect())
}

/// After a click that came to nothing: all is as it was, but for one try of each task that was started.
pub(super) async fn is_back(f: &Fixture, state: &Shared, before: &Value, tries: i64) -> (Value, Value) {
    let run = f.snapshot().await;
    assert_eq!(stands(&run), stands(before), "{}", run["summary"]);
    let seen = f.preview(state).await;
    assert!(has(&seen, "publish") && has(&seen, "end"), "{seen}");
    assert_eq!(has(&seen, "resume"), tries > 0, "{seen}");
    assert_eq!(seen["tasks"][0]["remaining"], tries, "{seen}");
    assert!(s(&seen, "unfinished").contains(WHY), "{seen}");
    (run, seen)
}

/// What was there before the click is merged, commit for commit.
pub(super) async fn merges(f: &mut Fixture, state: &Shared, seen: &Value, before: &Value) {
    assert_eq!(f.head(), f.baseline);
    click(f, state, seen, "publish").await.unwrap();
    assert_eq!(json!(f.head()), before["candidateSha"]);
    f.shutdown_current().await;
}

/// B1: the member came to its end, and the review sent it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_the_review_sends_back_starts_nobody_again_and_leaves_what_could_be_merged() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let (docs, asked) = (started(&f, "docs"), reviews(&f));
    let seen = f.preview(&state).await;
    script(&f, "NEEDS_REWORK", json!({"write": {"api.txt": "api verified\r\n"}}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert_eq!((started(&f, "api"), started(&f, "docs") - docs, reviews(&f) - asked), (1, 1, 1), "one click");
    let told = s(&run, "summary");
    assert!(told.contains("续做没有做成") && told.contains("该验收项未满足"), "{told}");
    let (_, seen) = is_back(&f, &state, &before, 1).await;
    merges(&mut f, &state, &seen, &before).await;
}

/// B2: one task was done, the one that rests on it was not.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_brings_a_part_leaves_what_could_be_merged() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    let member = |id: &str, more: Value| {
        let mut rule = json!({"match": format!("[执行单] {id} "), "lines": ["已写入。"]});
        rule.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        rule
    };
    let broken = json!({"workers": [member("api", json!({"write": {"api.txt": "api verified\r\n"}})), member("docs", json!({"exit": 1}))]});
    std::fs::write(f.root.join("script.json"), broken.to_string()).unwrap();
    click(&f, &state, &seen, "resume").await.unwrap();
    ended(&f, "REVIEWED").await;
    assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 2));
    let (_, seen) = is_back(&f, &state, &before, 1).await;
    merges(&mut f, &state, &seen, &before).await;
}

/// B3: the click is stored, and then its work cannot be started.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_cannot_be_started_is_as_if_nobody_had_clicked() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let mut seen = f.preview(&state).await;
    let folder = f.workspace.to_string_lossy().into_owned();
    // As soon as the click is stored, the session is no longer the one that was approved; or, later, once the new
    // candidate is there, the member's entry cannot be stored.
    let other = "CREATE TRIGGER breaks AFTER INSERT ON app_settings
                 WHEN NEW.key GLOB 'orchestration_run:*' AND json_extract(NEW.value_json, '$.phase') = 'PREPARING'
                 BEGIN UPDATE sessions SET workspace_path = 'elsewhere'; END";
    let full = "CREATE TRIGGER breaks BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'disk full'); END";
    for breaks in [other, full] {
        state.db.call(move |conn| Ok(conn.execute_batch(breaks)?)).await.unwrap();
        let refused = click(&f, &state, &seen, "resume").await.unwrap_err();
        assert!(!refused.message.is_empty());
        let folder = folder.clone();
        let mend = move |conn: &mut rusqlite::Connection| {
            conn.execute_batch("DROP TRIGGER breaks")?;
            Ok(conn.execute("UPDATE sessions SET workspace_path = ?", [folder])?)
        };
        state.db.call(mend).await.unwrap();
        assert_eq!(started(&f, "api"), 0);
        let left = git(&f.workspace, &["for-each-ref", "--format=%(refname:short)", "refs/heads/agentoffice/run-*"]);
        assert_eq!(json!(left), before["candidateBranch"], "no empty branch is left");
        seen = is_back(&f, &state, &before, 2).await.1;
    }
    merges(&mut f, &state, &seen, &before).await;
}

/// The member's program does not come up: nobody worked for the click. It is told as that, the run is what it was, no try
/// is used, and there is no card that would go back.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_whose_member_does_not_come_up_uses_no_try() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    assert!(before[super::super::take_back::CARD_BEFORE].is_null(), "{before}");
    let set = |path: Value| {
        for cli in state.cli_store.write().unwrap().iter_mut() {
            cli["executablePath"] = path.clone();
        }
    };
    let good: Vec<Value> = state.cli_store.read().unwrap().clone();
    set(json!(f.root.join("gone.exe").to_string_lossy()));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    let told = s(&run, "summary");
    assert!(told.contains("续做没有做成") && told.contains("没有启动任何成员，次数没有少") && told.contains("启动不起来"), "{told}");
    assert!(!told.contains("批准"), "{told}");
    *state.cli_store.write().unwrap() = good;
    assert_eq!(started(&f, "api"), 0);
    let (_, seen) = is_back(&f, &state, &before, 2).await;
    merges(&mut f, &state, &seen, &before).await;
}

/// B4: a member whose tries are used up is not asked again, and nobody is told to ask.
#[tokio::test(flavor = "multi_thread")]
async fn when_the_tries_are_used_up_the_message_says_what_is_left() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    for left in [1, 0] {
        let seen = f.preview(&state).await;
        script(&f, "PASS", json!({"write": {}, "lines": ["no"], "exit": 1}));
        click(&f, &state, &seen, "resume").await.unwrap();
        let run = ended(&f, "REVIEWED").await;
        let (told, offered) = (s(&run, "summary").to_string(), s(&run, "summary").contains("点“续做”"));
        assert_eq!(offered, left > 0, "{left} left: {told}");
        is_back(&f, &state, &before, left).await;
        if left == 0 {
            assert!(told.contains("“合入候选提交”") && told.contains("“保留现场并结束”"), "{told}");
        }
    }
    assert_eq!(started(&f, "api"), 2);
    let seen = f.preview(&state).await;
    assert!(!s(&seen, "reason").contains("点“续做”") && s(&seen, "reason").contains("“合入候选提交”"), "{seen}");
    merges(&mut f, &state, &seen, &before).await;
}

/// A run of `api` and of a check of it that writes nothing; the check was cut short.
async fn checked() -> (Fixture, Shared, Value) {
    let look = json!({"id": "look", "title": "核对 api", "agentId": "codex", "executionSpec": "核对 api.txt 的内容，回答结论并附上参考链接",
        "targetFiles": [], "writeScope": [], "role": "verify", "acceptanceCriteria": ["给出核对结论"], "dependsOn": ["api"]});
    let mut f = Fixture::setup_with(Point::StagedFirstItem, true, vec![look]).await;
    answers(&f, "核对完毕：api.txt 的内容正确，没有发现问题。依据：https://docs.rs/serde", 0);
    let state = f.restart().await;
    let rest = f.preview(&state).await;
    click(&f, &state, &rest, "resume").await.unwrap();
    let mut run = ended(&f, "REVIEWED").await;
    run["attempts"][1]["unfinished"] = json!(WHY);
    f.save_snapshot(&run).await;
    (f, state, run)
}

fn answers(f: &Fixture, line: &str, exit: i64) {
    let lines: Vec<&str> = Some(line).filter(|l| !l.is_empty()).into_iter().collect();
    let all = json!({"workers": [{"match": "[执行单] look ", "lines": lines, "exit": exit}]});
    std::fs::write(f.root.join("script.json"), all.to_string()).unwrap();
}

/// M3: a check changes nothing, however well it is done. What it says is looked at.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_that_is_done_again_is_judged_by_what_it_says() {
    let (mut f, state, before) = checked().await;
    let seen = f.preview(&state).await;
    assert_eq!(seen["continues"]["tasks"], json!(["look"]), "{seen}");
    answers(&f, "核对完毕：api.txt 的内容正确，没有发现问题。", 0);
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert!(s(&run, "summary").contains("续做没有做成"), "it named no link: {}", run["summary"]);
    assert_eq!((run["candidateSha"].clone(), started(&f, "look")), (before["candidateSha"].clone(), 2));

    let seen = f.preview(&state).await;
    answers(&f, "核对完毕：api.txt 的内容正确，没有发现问题。依据：https://docs.rs/serde", 0);
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    let seen = f.preview(&state).await;
    assert!(seen["unfinished"].is_null() && seen["continues"].is_null() && has(&seen, "publish"), "{seen}");
    assert!(!s(&run, "summary").contains("可能"), "{}", run["summary"]);
    merges(&mut f, &state, &seen, &before).await;
}

pub(super) async fn until(what: &str, done: impl AsyncFn() -> bool) {
    let from = Instant::now();
    while !done().await {
        assert!(from.elapsed() < Duration::from_secs(60), "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Two clicks at once and the same one again later: a request that was lost on the way back is sent again.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_click_twice_starts_nobody_twice() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let (docs, asked) = (started(&f, "docs"), reviews(&f));
    let seen = f.preview(&state).await;
    script(&f, "NEEDS_REWORK", json!({"write": {"api.txt": "api verified\r\n"}}));
    let (one, two) = tokio::join!(click(&f, &state, &seen, "resume"), click(&f, &state, &seen, "resume"));
    assert!(one.is_ok() || two.is_ok(), "{one:?} {two:?}");
    ended(&f, "REVIEWED").await;
    let (_, after) = is_back(&f, &state, &before, 1).await;
    let _ = click(&f, &state, &seen, "resume").await;
    // Another click that was made before: it agreed to a run that is no longer there.
    let mut late = seen.clone();
    late["revision"] = json!(seen["revision"].as_i64().unwrap() - 1);
    assert!(click(&f, &state, &late, "resume").await.is_err());
    super::super::dispatch::schedule(&state);
    let (_, still) = is_back(&f, &state, &before, 1).await;
    assert_eq!(after["revision"], still["revision"], "nothing was begun");
    assert_eq!((started(&f, "api"), started(&f, "docs") - docs, reviews(&f) - asked), (1, 1, 1));
    merges(&mut f, &state, &still, &before).await;
}

/// The kernel is gone after the member delivered and before the review was over. What it made is named.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_a_new_delivery_leaves_what_could_be_merged_and_names_the_new_one() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let docs = started(&f, "docs");
    let seen = f.preview(&state).await;
    let member = |id: &str, more: Value| {
        let mut rule = json!({"match": format!("[执行单] {id} "), "lines": ["已写入。"]});
        rule.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        rule
    };
    let hangs =
        json!({"workers": [member("api", json!({"write": {"api.txt": "api verified\r\n"}})), member("docs", json!({"hang": true}))]});
    std::fs::write(f.root.join("script.json"), hangs.to_string()).unwrap();
    click(&f, &state, &seen, "resume").await.unwrap();
    until("docs did not start", async || started(&f, "docs") > docs).await;
    let at_work = f.snapshot().await;
    let branch = s(&at_work, "candidateBranch").to_string();
    assert_ne!(at_work["candidateBranch"], before["candidateBranch"], "a candidate of its own");
    let state = f.restart().await;
    let (run, seen) = is_back(&f, &state, &before, 1).await;
    for told in [s(&run, "summary"), s(&seen, "reason")] {
        assert!(told.contains(&format!("分支 `{branch}`")), "{told}");
    }
    assert!(s(&run, "summary").contains("因重启而中断") && s(&run, "summary").contains("请到恢复区看"), "{}", run["summary"]);
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{branch}:api.txt")]), "14", "with its line end");
    assert_eq!((started(&f, "api"), started(&f, "docs")), (1, docs + 1));

    // The last try, and the kernel is gone once more: nobody is told to go on.
    script(&f, "PASS", json!({"write": {}, "hang": true}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("api did not start", async || started(&f, "api") == 2).await;
    let state = f.restart().await;
    let (run, seen) = is_back(&f, &state, &before, 0).await;
    // What can be done is for the recovery list to say, once it has looked.
    assert!(!s(&run, "summary").contains("点“续做”") && s(&run, "summary").contains("请到恢复区看"), "{}", run["summary"]);
    assert!(!s(&seen, "reason").contains("可以在恢复区点“续做”"), "{seen}");
    merges(&mut f, &state, &seen, &before).await;
}

/// What a member had written when it broke off is where the user is told, and what a go delivered in part is too.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_go_made_is_still_there_where_the_user_is_told() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    script(&f, "NEEDS_REWORK", json!({"write": {"api.txt": "api verified\r\n"}}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    let branch = s(&run["leftBehind"][0], "branch").to_string();

    let seen = f.preview(&state).await;
    script(&f, "PASS", json!({"write": {"api.txt": "half of it"}, "exit": 1}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    // The first go is all over by now: the second click waited for that.
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{branch}:api.txt")]), "14", "with its line end");
    let path = run["leftBehind"][1]["paths"][0].as_str().unwrap().to_string();
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&path).join("api.txt")).unwrap(), "half of it");
    let seen = f.preview(&state).await;
    assert!(s(&run, "summary").contains(&path) && !s(&run, "summary").contains(&branch), "of this go: {}", run["summary"]);
    assert!(s(&seen, "reason").contains(&path) && s(&seen, "reason").contains(&branch), "of all of them: {seen}");
    let (_, seen) = is_back(&f, &state, &before, 0).await;
    merges(&mut f, &state, &seen, &before).await;
}

/// Not merged, not to be gone on with: nobody is there who could do it.
#[tokio::test(flavor = "multi_thread")]
async fn while_nobody_can_do_it_going_on_is_not_offered() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let mut run = before.clone();
    run["routes"] = json!({});
    f.save_snapshot(&run).await;
    state.cli_store.write().unwrap().iter_mut().for_each(|cli| cli["installed"] = json!(false));
    let seen = f.preview(&state).await;
    assert!(!has(&seen, "resume") && seen["continues"].is_null(), "{seen}");
    assert!(s(&seen, "reason").contains("现在不能续做：没有能做") && has(&seen, "publish"), "{seen}");
    merges(&mut f, &state, &seen, &before).await;
}

/// Where the review had sent the work back, a go that comes to nothing leaves that, and the user's way out of it.
#[tokio::test(flavor = "multi_thread")]
async fn work_that_was_sent_back_is_so_again_after_a_go_that_fails() {
    let (mut f, state, before) = waiting("NEEDS_REWORK", "NEEDS_REWORK").await;
    for left in [1, 0] {
        let seen = f.preview(&state).await;
        script(&f, "PASS", json!({"write": {}, "lines": ["no"], "exit": 1}));
        click(&f, &state, &seen, "resume").await.unwrap();
        let run = ended(&f, "NEEDS_REWORK").await;
        assert_eq!(stands(&run), stands(&before));
        let seen = f.preview(&state).await;
        assert_eq!((has(&seen, "resume"), has(&seen, "dismiss")), (left > 0, true), "{seen}");
        for told in [s(&run, "summary"), s(&seen, "reason")] {
            assert_eq!(told.contains("点“收起，不续做”"), left == 0, "{told}");
        }
        assert_eq!(s(&run, "summary").contains("点“续做”"), left > 0, "{}", run["summary"]);
        assert!(!s(&seen, "reason").contains("现在不能续做"), "{seen}");
    }
    assert_eq!(started(&f, "api"), 2);
    f.shutdown_current().await;
}

/// Whomever the review blames, one member that was cut short stops all rework by itself: the user decides.
#[tokio::test(flavor = "multi_thread")]
async fn no_task_of_a_run_with_work_cut_short_is_done_again_by_itself() {
    let mut f = Fixture::setup(Point::StagedFirstItem, true).await;
    let mut run = f.snapshot().await;
    run["attempts"][0]["unfinished"] = json!(WHY);
    f.save_snapshot(&run).await;
    let docs = json!({"match": "[执行单] docs ", "write": {"docs.txt": "docs verified\n"}, "lines": ["已写入。"]});
    let sent = json!({"review": {"verdict": "NEEDS_REWORK", "blame": "docs"}, "workers": [docs]});
    std::fs::write(f.root.join("script.json"), sent.to_string()).unwrap();
    let state = f.restart().await;
    let rest = f.preview(&state).await;
    click(&f, &state, &rest, "resume").await.unwrap();
    ended(&f, "NEEDS_REWORK").await;
    assert_eq!((started(&f, "api"), started(&f, "docs"), reviews(&f)), (0, 1, 1));
    // Both are the user's to have done again: the one cut short, and the one sent back.
    let seen = f.preview(&state).await;
    assert_eq!(seen["continues"]["tasks"], json!(["api", "docs"]), "{seen}");
    f.shutdown_current().await;
}

/// The one thing that ends the run: the user's own stop, of all of it or of one of its tasks. The question before a go says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_the_user_stops_ends_the_run() {
    for whole in [true, false] {
        let (f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        script(&f, "PASS", json!({"write": {}, "hang": true}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("api did not start", async || started(&f, "api") == 1).await;
        if whole {
            super::super::control::stop_session(&state, &f.session_id).await.unwrap();
        } else {
            let thread = s(&f.snapshot().await["taskThreads"], "api").to_string();
            super::super::control::intervene(&state, &thread, "abort", None).await.unwrap();
        }
        until("it is still at work", async || {
            let run = f.snapshot().await;
            run["settled"] == true && !["PREPARING", "RUNNING", "REVIEWING"].contains(&s(&run, "phase"))
        })
        .await;
        let run = f.snapshot().await;
        assert!(!open(&run) && run["phase"] != "REVIEWED", "{whole}: {run}");
        let mut again = seen.clone();
        again["revision"] = run["revision"].clone();
        for action in ["publish", "resume"] {
            assert!(click(&f, &state, &again, action).await.is_err(), "{whole}: {action}");
        }
        assert_eq!((git(&f.workspace, &["rev-parse", "HEAD"]) == before["candidateSha"], started(&f, "api")), (false, 1));
    }
}
