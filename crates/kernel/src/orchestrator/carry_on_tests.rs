//! The user's "go on" with work a usage limit cut short: who is started is counted at the stub that stands in for
//! the member, with a real repository, review and recovery. The ways through HTTP are in `flow-unfinished.test.ts`.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::recovery_matrix_tests::{Fixture, Point, RUN_ID, recovery_request};
use super::super::{recovery, recovery_ops, runs};
use super::*;
use crate::server::Shared;

pub(super) const WHY: &str = "成员没有正常做完就停了，交付可能不完整：Claude 的用量到了上限。";

pub(super) fn started(f: &Fixture, task: &str) -> usize {
    let rule = format!("[执行单] {task} ");
    f.stub_calls().iter().filter(|c| c["event"] == "worker" && c["match"] == rule.as_str()).count()
}

pub(super) fn script(f: &Fixture, verdict: &str, api: Value) {
    let member = |id: &str, more: Value| {
        let mut rule =
            json!({"match": format!("[执行单] {id} "), "write": {format!("{id}.txt"): format!("{id} verified\n")}, "lines": ["已写入。"]});
        rule.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        rule
    };
    let all = json!({"review": {"verdict": verdict}, "workers": [member("api", api), member("docs", json!({}))]});
    std::fs::write(f.root.join("script.json"), all.to_string()).unwrap();
}

pub(super) fn has(preview: &Value, action: &str) -> bool {
    preview["actions"].as_array().unwrap().iter().any(|a| a == action)
}

pub(super) fn request(preview: &Value, action: &str) -> Value {
    let mut request = recovery_request(preview, action);
    request["idempotencyKey"] = json!(format!("{action}-{}", preview["revision"]));
    if action == "resume" && preview["continues"].is_object() {
        request["shown"] = preview["continues"]["shown"].clone();
    }
    request
}

pub(super) async fn click(f: &Fixture, state: &Shared, preview: &Value, action: &str) -> Result<Value, crate::error::ApiError> {
    recovery_ops::confirm(state, &f.session_id, RUN_ID, &request(preview, action)).await
}

/// The run once it has ended again, in `phase`.
pub(super) async fn ended(f: &Fixture, phase: &str) -> Value {
    let from = Instant::now();
    loop {
        let run = f.snapshot().await;
        if run["settled"] == true && !["PREPARING", "RUNNING", "REVIEWING"].contains(&s(&run, "phase")) {
            assert_eq!(run["phase"], phase, "{}", run["summary"]);
            return run;
        }
        assert!(from.elapsed() < Duration::from_secs(120), "still at work: {run}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A run with both tasks delivered, `api` cut short, that the review answered with `verdict`.
pub(super) async fn waiting(verdict: &str, phase: &str) -> (Fixture, Shared, Value) {
    let mut f = Fixture::setup(Point::StagedFirstItem, true).await;
    let mut run = f.snapshot().await;
    run["attempts"][0]["unfinished"] = json!(WHY);
    f.save_snapshot(&run).await;
    script(&f, verdict, json!({}));
    let state = f.restart().await;
    let rest = f.preview(&state).await;
    assert!(rest["continues"].is_null(), "the rest of a plan comes first: {rest}");
    click(&f, &state, &rest, "resume").await.unwrap();
    let run = ended(&f, phase).await;
    assert_eq!((started(&f, "api"), started(&f, "docs")), (0, 1));
    (f, state, run)
}

#[tokio::test(flavor = "multi_thread")]
async fn work_sent_back_starts_nobody_until_the_click_and_then_goes_on_from_what_is_there() {
    let (mut f, state, run) = waiting("NEEDS_REWORK", "NEEDS_REWORK").await;
    let summary = s(&run, "summary");
    assert!(summary.contains(WHY) && summary.contains("软件没有自动重做") && summary.contains("“续做”"), "{summary}");
    let seen = f.preview(&state).await;
    assert!(has(&seen, "resume") && has(&seen, "dismiss") && !has(&seen, "publish"), "{seen}");
    assert!(s(&seen, "reason").contains(WHY) && s(&seen, "reason").contains("复核要求返工"), "{seen}");
    assert!(seen["continues"]["tasks"].as_array().unwrap().contains(&json!("api")), "{seen}");
    // What the run's own pump would start it starts now, not at the click.
    super::super::dispatch::schedule(&state);
    let waits = f.preview(&state).await;
    assert_eq!((waits["phase"].clone(), started(&f, "api")), (json!("NEEDS_REWORK"), 0));

    // A click that agreed to something else is none.
    let mut other = seen.clone();
    other["continues"]["shown"] = json!("nothing of the kind");
    assert_eq!(click(&f, &state, &other, "resume").await.unwrap_err().code, Some("SHOWN_CHANGED"));
    assert_eq!(started(&f, "api"), 0);

    script(&f, "PASS", json!({"write": {"api.txt": "api verified\r\n"}}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let done = ended(&f, "REVIEWED").await;
    assert_eq!(started(&f, "api"), 1);
    // The member began with the delivery that was there, and was told so.
    let last = arr(&done["attempts"]).iter().rfind(|a| a["taskId"] == "api").unwrap().clone();
    assert_eq!(last["input"], run["candidateSha"]);
    let id = last["threadId"].as_str().unwrap().to_string();
    let thread = state.db.call(move |conn| runs::get_thread(conn, &id)).await.unwrap().unwrap();
    let told = s(&thread, "reworkReason");
    assert!(told.contains("不要从头重写") && told.contains("复核意见") && told.contains("该验收项未满足"), "{told}");
    assert!(s(&done, "summary").contains("你点了“续做”后又启动过它"), "{}", done["summary"]);
    // Whole now: it waits for the merge like any run that was continued, and says nothing of a half.
    let seen = f.preview(&state).await;
    assert!(has(&seen, "publish") && seen["continues"].is_null() && seen["unfinished"].is_null(), "{seen}");
    assert_eq!(f.head(), f.baseline);
    click(&f, &state, &seen, "publish").await.unwrap();
    assert_eq!(std::fs::read_to_string(f.workspace.join("api.txt")).unwrap(), "api verified\r\n");
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_brings_nothing_leaves_the_delivery_that_was_paid_for() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    for round in [1, 2] {
        let seen = f.preview(&state).await;
        assert!(has(&seen, "publish") && has(&seen, "resume") && has(&seen, "end"), "{seen}");
        script(&f, "PASS", json!({"write": {}, "lines": ["no"], "exit": 1}));
        click(&f, &state, &seen, "resume").await.unwrap();
        let run = ended(&f, "REVIEWED").await;
        assert_eq!(started(&f, "api"), round, "one start for one click");
        assert_eq!(run["candidateSha"], before["candidateSha"]);
        assert!(s(&run, "summary").contains("续做没有做成") && s(&run, "summary").contains(WHY), "{}", run["summary"]);
    }
    let seen = f.preview(&state).await;
    assert!(s(&seen, "unfinished").contains(WHY), "{seen}");
    assert_eq!(seen["tasks"][0]["attempts"], 3, "the tries count");
    click(&f, &state, &seen, "publish").await.unwrap();
    assert_eq!(json!(f.head()), before["candidateSha"], "what was there can still be used");
    f.shutdown_current().await;
}

/// A member that finds nothing left to do is asked once, not until it changes something.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_leaves_it_as_it_is_is_asked_once_and_the_user_still_reads_why() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    script(&f, "PASS", json!({"write": {}, "lines": ["都已经写完了。"]}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 2));
    assert_eq!(run["candidateSha"], before["candidateSha"]);
    let seen = f.preview(&state).await;
    assert!(has(&seen, "publish") && has(&seen, "resume"), "{seen}");
    // It ended well, and did nothing: whether it is whole is for the user to see.
    assert!(s(&seen, "unfinished").contains(UNCHANGED) && !s(&seen, "unfinished").contains(WHY), "{seen}");
    assert_eq!(seen["tasks"][0]["files"], json!(["api.txt"]));
    click(&f, &state, &seen, "publish").await.unwrap();
    assert_eq!(json!(f.head()), before["candidateSha"]);
    f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_in_the_middle_of_it_starts_nobody_and_keeps_the_delivery() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    script(&f, "PASS", json!({"write": {}, "hang": true}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let from = Instant::now();
    while started(&f, "api") == 0 {
        assert!(from.elapsed() < Duration::from_secs(60), "it did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let state = f.restart().await;
    let run = f.snapshot().await;
    assert_eq!((&run["phase"], &run["candidateSha"]), (&json!("REVIEWED"), &before["candidateSha"]), "{}", run["summary"]);
    assert_eq!((f.head(), started(&f, "api")), (f.baseline.clone(), 1));
    let seen = f.preview(&state).await;
    assert!(has(&seen, "publish") && has(&seen, "resume") && s(&seen, "unfinished").contains(WHY), "{seen}");
    click(&f, &state, &seen, "publish").await.unwrap();
    assert_eq!(json!(f.head()), before["candidateSha"]);
    f.shutdown_current().await;
}

pub(super) fn stored() -> Value {
    json!({"sessionId": "s", "runId": "r", "phase": "REVIEWED", "settled": true, "allowAutoPublish": true, "candidateSha": "c",
        "tasks": [{"id": "a", "title": "a"}, {"id": "b", "title": "b", "dependsOn": ["a"]}, {"id": "c", "title": "c"}],
        "attempts": [{"id": "1", "taskId": "a", "receipt": "PASSED", "after": "x", "unfinished": WHY},
            {"id": "2", "taskId": "b", "receipt": "PASSED", "after": "y"}, {"id": "3", "taskId": "c", "receipt": "PASSED", "after": "z"}]})
}

#[test]
fn it_is_offered_only_while_the_delivery_waits() {
    assert!(open(&stored()) && recovery::undecided(&stored()));
    let with = |key: &str, value: Value| {
        let mut run = stored();
        run[key] = value;
        run
    };
    for (key, value) in [("phase", json!("BLOCKED")), ("phase", json!("NEEDS_REWORK")), ("writeBack", json!({"state": "conflict"}))] {
        let run = with(key, value);
        assert!(open(&run) && recovery::undecided(&run), "{run}");
    }
    let whole = with("attempts", json!([{"id": "1", "taskId": "a", "receipt": "PASSED", "after": "x"}]));
    let closed = [
        whole,
        with("settled", json!(false)),
        with("phase", json!("PUBLISHED")),
        with("phase", json!("RUNNING")),
        with("allowAutoPublish", json!(false)),
        with("cancelled", json!(true)),
        with("dismissed", json!(true)),
        with("endedTasks", json!(["c"])),
        with("writeBack", json!({"state": "writing"})),
        with("writeBack", json!({"state": "unfinished"})),
        with("writeBack", json!({"state": "written"})),
    ];
    for run in closed {
        assert!(!open(&run), "{run}");
    }
}

#[test]
fn it_does_again_what_was_cut_short_or_sent_back_and_what_rests_on_it() {
    let mut run = stored();
    assert_eq!(tasks(&run), ["a", "b"]);
    run[SENT_BACK] = json!({"sha": "c", "tasks": {"c": "改这里"}});
    assert_eq!(tasks(&run), ["a", "b", "c"]);
    assert_eq!(why(&run, "c").as_deref(), Some("改这里"));
    assert_eq!(why(&run, "b").as_deref(), Some("前置任务重新交付，原验证结果作废"));
    run[SENT_BACK]["sha"] = json!("an earlier candidate");
    assert_eq!(tasks(&run), ["a", "b"]);
}

#[test]
fn putting_back_makes_the_run_what_it_was_and_keeps_the_new_tries() {
    let mut before = stored();
    before["lockedAgentIds"] = json!({"c": "claude"});
    before["taskThreads"] = json!({"a": "ta", "b": "tb", "c": "tc"});
    before["candidateBranch"] = json!("of-before");
    let routes = json!({"a": ["before"]});
    let mut run = before.clone();
    claim(&mut run, routes.clone());
    assert_eq!(super::super::delivery::unfinished_of(&run), None, "it is being done again");
    assert!(run["attempts"][0].get("rework").is_none(), "a limit is no rework of the member's own");
    assert_eq!(run["attempts"][1]["rework"], "downstream");
    // What came after the click, up to a new delivery on a candidate of its own.
    run["phase"] = json!("RUNNING");
    run["settled"] = json!(false);
    run["lockedAgentIds"] = json!({"a": "codex"});
    run["taskThreads"]["a"] = json!("another");
    run["candidateBranch"] = json!("of-the-go");
    let new =
        [json!({"id": "4", "taskId": "a", "receipt": "PASSED", "after": "n"}), json!({"id": "5", "taskId": "b", "receipt": "FAILED"})];
    run["attempts"].as_array_mut().unwrap().extend(new);
    run["candidateSha"] = json!("d");
    let mut stopped = run.clone();
    stopped["cancelled"] = json!(true);
    assert!(!put_back_stored(&mut stopped));
    for phase in ["PREPARING", "RUNNING", "REVIEWING"] {
        let mut run = run.clone();
        run["phase"] = json!(phase);
        assert!(put_back_stored(&mut run), "{phase}");
        let ids: Vec<&str> = arr(&run["attempts"]).iter().map(|a| s(a, "id")).collect();
        assert_eq!(ids, ["4", "5", "1", "2", "3"], "those that count are the last ones");
        assert_eq!(run["attempts"].as_array().unwrap()[2..], before["attempts"].as_array().unwrap()[..]);
        for key in ["phase", "settled", "candidateSha", "candidateBranch", "taskThreads", "lockedAgentIds"] {
            assert_eq!(run[key], before[key], "{key}");
        }
        assert_eq!((&run["routes"], tasks(&run)), (&routes, tasks(&before)));
        assert_eq!(tries_left(arr(&run["attempts"]), &tasks(&run), |_| Some(3)), Tries { least: 1, most: 1 }, "the tries count");
        assert!(left_behind(&run, true).unwrap().contains("`of-the-go`"));
        assert!(!put_back_stored(&mut run), "only once");
    }
}

#[test]
fn a_check_is_never_taken_as_done_since_it_changed_nothing() {
    for (task, changes) in [
        (json!({"role": "implement", "writeScope": ["a"]}), true),
        (json!({"role": "implement"}), true),
        (json!({"role": "verify", "writeScope": ["a"]}), false),
        (json!({"role": "docs", "writeScope": []}), false),
    ] {
        assert_eq!(changes_files(&task), changes, "{task}");
        let mut one = task.clone();
        one["id"] = json!("one");
        let before = [json!({"taskId": "one", "receipt": "PASSED", "before": "a", "after": "b", "unfinished": WHY})];
        assert_eq!(kept_of(&before, &one), changes.then_some(Kept { cut: true }), "{task}");
    }
}

/// The reviewer may have done the go that came to nothing: none of it is in what was reviewed before.
#[test]
fn the_review_of_what_stands_is_not_changed_by_who_did_the_go() {
    use super::super::delivery::independent;
    let mut attempts =
        vec![json!({"id": "2", "taskId": "a", "agentId": "claude", "aside": true}), json!({"id": "1", "taskId": "a", "agentId": "codex"})];
    assert!(independent("claude", &attempts) && !independent("codex", &attempts));
    attempts[0]["aside"] = Value::Null;
    assert!(!independent("claude", &attempts));
}

/// What is said of the ways on is said for the tries that are left, in the words of the buttons that are there.
#[test]
fn nobody_is_sent_to_a_button_that_is_not_there() {
    let mut run = stored();
    for (phase, kind, way) in [
        ("REVIEWED", Value::Null, "“合入候选提交”"),
        ("REVIEWED", json!("localFolder"), "“写回文件夹”"),
        ("NEEDS_REWORK", Value::Null, "“收起，不续做”"),
        ("BLOCKED", json!("localFolder"), "“收起，不续做”"),
    ] {
        run["phase"] = json!(phase);
        run["targetKind"] = kind;
        let once = what_now(&run, Tries { least: 1, most: 1 });
        assert!(once.contains("点“续做”") && once.ends_with("最多还能续做 1 次。"), "{once}");
        let spent = what_now(&run, Tries::NONE);
        assert!(!spent.contains("点“续做”") && spent.contains(way) && spent.contains("不能再续做"), "{spent}");
        assert_eq!(spent.contains("“保留现场并结束”"), phase == "REVIEWED" || run["targetKind"].is_string(), "{spent}");
    }
}

/// What is told of the tries left is what is let through, whatever the members come to: how often a task can be started when
/// each breaks off, and when none does.
#[test]
fn the_tries_that_are_told_are_those_that_are_let_through() {
    let one = |exit: bool| if exit { json!({"taskId": "a", "checkpoint": {"kind": "cli-exit"}}) } else { json!({"taskId": "a"}) };
    let started = |mut attempts: Vec<Value>, limit: i64, exit: bool| {
        let had = attempts.len();
        while super::super::recovery::retries_left(&attempts, Some(limit)) > 0 {
            attempts.push(one(exit));
        }
        (attempts.len() - had) as i64
    };
    let again = ["a".to_string()];
    for limit in 1..=6 {
        for made in 0..=limit as usize {
            for exits in 0..=made.min(3) {
                let attempts: Vec<Value> = (0..made).map(|i| one(i < exits)).collect();
                let told = tries_left(&attempts, &again, |_| Some(limit));
                let so = Tries { least: started(attempts.clone(), limit, true), most: started(attempts, limit, false) };
                assert_eq!(told, so, "{made} of {limit}, {exits} broke off");
            }
        }
    }
    let attempts = [one(true), one(true)];
    assert_eq!(tries_left(&attempts, &again, |_| None), Tries { least: 1, most: 4 });
    let told = what_now(&stored(), Tries { least: 1, most: 4 });
    assert!(told.ends_with("最多还能续做 4 次；成员每次都异常退出的话，只能再做 1 次。"), "{told}");
}
