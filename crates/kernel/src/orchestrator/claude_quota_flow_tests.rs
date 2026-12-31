//! What becomes of a run that ended at the account's limit: a member's receipt, the supervisor's answer and
//! a plan. Stand-in CLIs only.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::orchestrator::carry_on::{Kept, UNCHANGED};
use crate::orchestrator::claude_stream::read_planning_result;
use crate::orchestrator::direct::stdin_tests::stand_in;
use crate::orchestrator::direct::{Ask, Outcome, reply};
use crate::orchestrator::exit_confirm::test_state;
use crate::orchestrator::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use crate::pty::PtySpec;
use crate::repo;
use crate::worktree::{self, Context, Worktrees};

/// Only against a test that hangs; not an assertion on how fast the product is.
const HANG_GUARD: Duration = Duration::from_secs(60);
const SAID: &str = "You've hit your session limit · resets 3:45pm";
const LIMIT: &str = "Claude 的用量到了上限";

/// A run as the CLI writes it, with the fields that make its lines longer than a terminal is wide.
fn run(text: &str, last: Value) -> Vec<Value> {
    vec![
        json!({"type":"system","subtype":"init","model":"stub-model","session_id":"0".repeat(36),"tools":["Bash","Edit","Read","Write"],"cwd":"/a/folder/with/a/long/name/for/this/line"}),
        json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":text}],"usage":{"input_tokens":12,"output_tokens":5}}}),
        last,
    ]
}

fn at_the_limit() -> Value {
    json!({"type":"result","subtype":"success","is_error":true,"api_error_status":429,"num_turns":3,"result":SAID,"session_id":"0".repeat(36),"permission_denials":[],"usage":{"input_tokens":12,"output_tokens":5}})
}

fn done(text: &str) -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"api_error_status":null,"result":text})
}

fn lines(events: &[Value]) -> String {
    events.iter().map(|e| format!("{e}\n")).collect()
}

/// The receipt of a member whose folder is `ctx`, on its first of three attempts.
async fn receipt(data: &Path, ctx: Option<&Context>, agent: &str, code: i64, log: &str) -> Value {
    receipt_of(data, ctx, agent, Exit { code: Some(code), timed_out: false, started: true }, log, None).await
}

async fn receipt_of(data: &Path, ctx: Option<&Context>, agent: &str, exit: Exit, log: &str, kept: Option<Kept>) -> Value {
    let thread = json!({"id": "t-quota", "title": "写入 a.ts", "attempt": 1, "maxAttempts": 3, "targetFiles": ["a.ts"]});
    let task = json!({"id": "task_1", "role": "implement", "writeScope": ["a.ts"], "targetFiles": ["a.ts"]});
    let input = ReceiptInput {
        thread: &thread,
        task: &task,
        ctx,
        exit: &exit,
        log,
        aborted: false,
        checkpoint: exit.code != Some(0),
        started_at: crate::util::now_ms() - 100,
        agent,
        goal: "写入 a.ts",
        prior: &[],
        assistant: "",
    };
    receipt_with(input, &Worktrees::new(data), ReceiptMeta { timeout_s: 600, kept, ..Default::default() }).await
}

#[tokio::test]
async fn a_member_at_the_limit_is_not_sent_back_and_its_receipt_says_why() {
    let dir = crate::util::test_dir("quota-receipt");
    let stopped = lines(&run("先改了一半", at_the_limit()));
    // Its folder: made by the kernel, with what the member had written.
    let folder = dir.join("worktrees").join("s").join("t-quota");
    std::fs::create_dir_all(&folder).unwrap();
    let first: [&[&str]; 4] = [
        &["init", "-q"],
        &["config", "user.name", "t"],
        &["config", "user.email", "t@example.invalid"],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ];
    for args in first {
        assert!(worktree::git(&folder, args).await.ok, "git {args:?}");
    }
    std::fs::write(folder.join("half.ts"), "paid for").unwrap();
    let ctx = Context { is_git_worktree: true, workspace_path: dir.to_path_buf(), execution_path: folder.clone(), ..Default::default() };
    let told = |rec: &Value| {
        let summary = rec["summary"].as_str().unwrap().to_string();
        assert!(
            summary.contains(LIMIT) && summary.contains(SAID) && (summary.contains("不会为此自动重试") || rec["unfinished"].is_string()),
            "{summary}"
        );
        summary
    };
    let rec = receipt(&dir, Some(&ctx), "claude", 1, &stopped).await;
    assert_eq!(rec["status"], "FAILED", "{rec}");
    assert!(told(&rec).contains("已保留现场"));
    assert_eq!(std::fs::read_to_string(folder.join("half.ts")).unwrap(), "paid for");
    // Ended without an error code: what is there goes to the review, with a word that it may not be all.
    let rec = receipt(&dir, Some(&ctx), "claude", 0, &stopped).await;
    assert_eq!((&rec["status"], &rec["filesChanged"]), (&json!("PASSED"), &json!(1)), "{rec}");
    let said = told(&rec);
    let whole = rec["unfinished"].as_str().unwrap();
    assert!(whole.contains("交付可能不完整") && whole.contains(LIMIT) && whole.contains(SAID) && said.contains(whole), "{rec}");
    // Not even a review that sends it back starts it again (`finish::requeue`).
    assert!(said.contains("软件不会自己重做这个任务") && !said.contains("可能会再启动"), "{said}");
    // Nothing usable: it ends here, on the first of three attempts, and the folder stays.
    assert!(worktree::git(&folder, &["rm", "-q", "-f", "half.ts"]).await.ok);
    let rec = receipt(&dir, Some(&ctx), "claude", 0, &stopped).await;
    assert_eq!(rec["status"], "FAILED", "{rec}");
    told(&rec);
    assert!(folder.join(".git").exists());
    // Asked by the user's "go on", only a member that came to its end may leave what it delivered before as it is.
    let kept = Some(Kept { cut: true });
    let whole = lines(&run("都写完了", done("都写完了")));
    for (timed_out, log, status) in [(false, &whole, "PASSED"), (false, &stopped, "FAILED"), (true, &whole, "FAILED")] {
        let exit = Exit { code: Some(0), timed_out, started: true };
        let rec = receipt_of(&dir, Some(&ctx), "claude", exit, log, kept).await;
        assert_eq!(rec["status"], status, "{rec}");
        assert_eq!(rec["unfinished"] == UNCHANGED, status == "PASSED", "{rec}");
    }
}

/// The same words from the member, from its tools and from another CLI: everything stays as it was.
#[tokio::test]
async fn talk_of_a_rate_limit_is_not_one() {
    let dir = crate::util::test_dir("quota-talk");
    let talk = format!("rate limit, 429, usage limit reached: {SAID} {}", at_the_limit());
    let tool = json!({"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":talk}]}});
    let mut events = run(&talk, done(&talk));
    events.insert(2, tool);
    let log = format!("rate limit exceeded\n{}", lines(&events));
    let rec = receipt(&dir, None, "claude", 0, &log).await;
    assert_eq!(rec["status"], "NEEDS_REWORK", "{rec}");
    assert!(!rec["summary"].as_str().unwrap().contains(LIMIT), "{rec}");
    let rec = receipt(&dir, None, "claude", 1, &log).await;
    assert_eq!(rec["summary"], "CLI 已退出（退出码 1），未交付，已保留现场。");
    // No such signal is known of the others, whatever they print.
    let rec = receipt(&dir, None, "codex", 1, &lines(&run("x", at_the_limit()))).await;
    assert_eq!(rec["summary"], "CLI 已退出（退出码 1），未交付，已保留现场。");
}

/// Through a real terminal of the usual width: it does not break the events, which are longer than its lines, so
/// each still is one line of the log. (One that was broken would not be put together again.)
#[tokio::test]
async fn the_signal_survives_a_terminal() {
    let (dir, state) = test_state("quota-pty");
    let file = dir.join("events.jsonl");
    std::fs::write(&file, lines(&run(&"长".repeat(300), at_the_limit()))).unwrap();
    let script = "process.stdout.write(require('fs').readFileSync(process.argv[1]),()=>process.exit(1))";
    let args = vec!["-e".into(), script.into(), file.to_string_lossy().into_owned()];
    let (_, watched) = state.pty.create_watched(PtySpec::new("t-quota", "s", "node", args, &*dir)).unwrap();
    let (exit, output) = tokio::time::timeout(HANG_GUARD, watched.wait()).await.expect("the terminal ends");
    let rec = receipt(&dir, None, "claude", exit.code.unwrap().into(), &output).await;
    assert!(rec["summary"].as_str().unwrap().contains(SAID), "{rec}\n{output:?}");
}

#[test]
fn a_plan_names_the_limit_and_one_that_came_after_a_retry_is_kept() {
    let error = |events: &[Value], code| read_planning_result(&lines(events), Some(code), false, false, false).error;
    for code in [0, 1] {
        let said = error(&run("", at_the_limit()), code).unwrap();
        assert!(said.contains(LIMIT) && said.contains(SAID), "exit {code}: {said}");
    }
    let retry = |error: &str| json!({"type":"system","subtype":"api_retry","attempt":1,"error_status":429,"error":error});
    for why in ["rate_limit", "overloaded", "authentication_failed"] {
        let mut events = run("方案", done("方案"));
        events.insert(1, retry(why));
        let outcome = read_planning_result(&lines(&events), Some(0), false, false, false);
        assert_eq!((outcome.text.as_deref(), outcome.error), (Some("方案"), None), "{why}");
    }
    let failed = json!({"type":"result","subtype":"success","is_error":true,"result":"API Error"});
    assert!(error(&run("", failed.clone()), 1).unwrap().contains("请求失败"));
    assert!(error(&[retry("authentication_failed"), failed], 1).unwrap().contains("登录验证失败"));
}

/// Asks the supervisor `goal` with a stand-in that prints `events`; what the chat then holds, and how often
/// the CLI was started.
async fn asked(tag: &str, events: &[Value], code: i32, status_inquiry: bool) -> (bool, String, usize) {
    let (dir, state) = test_state(tag);
    std::fs::write(dir.join("events.jsonl"), lines(events)).unwrap();
    let script = format!(
        "fs.appendFileSync(__dirname+'/started','x');fs.writeSync(1,fs.readFileSync(__dirname+'/events.jsonl'));process.exitCode={code};"
    );
    let exe = stand_in(&dir, "claude", &script);
    let workspace = dir.to_string_lossy().into_owned();
    let ws = workspace.clone();
    let session = state
        .db
        .call(move |conn| {
            let new = repo::NewSession {
                title: Some("额度".into()),
                workspace_path: Some(ws.clone()),
                supervisor_agent_id: None,
                require_plan_approval: None,
            };
            repo::create_session(conn, new, &ws, "claude")
        })
        .await
        .unwrap();
    let id = session["id"].as_str().unwrap().to_string();
    let agents = [json!({"id": "claude", "name": "claude", "displayName": "Claude", "kind": "cli", "installed": true,
                         "executablePath": exe.to_string_lossy()})];
    let ask = Ask {
        session_id: &id,
        workspace: &workspace,
        supervisor: "claude",
        agents: &agents,
        goal: "你好",
        said_by: None,
        unattended: false,
        session_memory: "",
        status_inquiry,
        policy: &json!({}),
    };
    let outcome = tokio::time::timeout(HANG_GUARD, reply(&state, ask)).await.expect("the answer ends").unwrap();
    let messages = state.db.call(move |conn| repo::list_messages(conn, &id)).await.unwrap();
    let said = messages.last().unwrap()["content"].as_str().unwrap().to_string();
    let started = std::fs::read_to_string(dir.join("started")).unwrap().len();
    (matches!(outcome, Outcome::Answered), said, started)
}

#[tokio::test]
async fn the_supervisor_says_it_in_the_chat_and_nobody_is_asked_again() {
    for code in [0, 1] {
        let (answered, said, started) = asked("quota-chat", &[at_the_limit()], code, false).await;
        assert!(answered, "going on to a plan asks the same account again: {said}");
        assert!(said.starts_with(LIMIT) && said.matches(SAID).count() == 1, "exit {code}: {said}");
        assert_eq!(started, 1);
    }
}

#[tokio::test]
async fn what_was_answered_before_the_limit_stays() {
    let (answered, said, _) = asked("quota-part", &run("这一半已经说了。", at_the_limit()), 1, false).await;
    assert!(answered);
    assert!(said.starts_with("这一半已经说了。\n\n> ⚠️ 回答到这里中断了。") && said.contains(LIMIT), "{said}");
}

#[tokio::test]
async fn a_question_about_progress_still_gets_the_report() {
    let (answered, said, _) = asked("quota-status", &[at_the_limit()], 1, true).await;
    assert!(answered);
    let (why, report) = said.split_once("以下按任务记录回报。\n\n").expect("both");
    assert!(why.starts_with(LIMIT) && !report.trim().is_empty(), "{said}");
}

#[tokio::test]
async fn an_answer_that_only_talks_about_limits_is_an_answer() {
    let talk = format!("rate limit 是什么：{SAID}");
    let (answered, said, _) = asked("quota-not", &run(&talk, done(&talk)), 0, false).await;
    assert!(answered);
    assert_eq!(said, talk);
}
