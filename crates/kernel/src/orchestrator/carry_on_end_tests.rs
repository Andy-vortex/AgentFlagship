//! How a "go on" may end: with a new delivery that passed its review, or with the run as it was before the click.
//! The user clicks once, so nobody is started twice, and what could be merged before can be merged after.

use serde_json::{Value, json};

use super::super::recovery_matrix_tests::{Fixture, Point};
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
async fn is_back(f: &Fixture, state: &Shared, before: &Value, tries: i64) -> (Value, Value) {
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
async fn merges(f: &mut Fixture, state: &Shared, seen: &Value, before: &Value) {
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
    let seen = f.preview(&state).await;
    let folder = f.workspace.to_string_lossy().into_owned();
    // As soon as the click is stored, the session is no longer the one that was approved.
    let breaks = "CREATE TRIGGER breaks AFTER INSERT ON app_settings
                  WHEN NEW.key GLOB 'orchestration_run:*' AND json_extract(NEW.value_json, '$.phase') = 'PREPARING'
                  BEGIN UPDATE sessions SET workspace_path = 'elsewhere'; END";
    state.db.call(move |conn| Ok(conn.execute_batch(breaks)?)).await.unwrap();
    let refused = click(&f, &state, &seen, "resume").await.unwrap_err();
    assert!(!refused.message.is_empty());
    let mend = move |conn: &mut rusqlite::Connection| {
        conn.execute_batch("DROP TRIGGER breaks")?;
        Ok(conn.execute("UPDATE sessions SET workspace_path = ?", [folder])?)
    };
    state.db.call(mend).await.unwrap();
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
