//! Git that does not answer is not git that says "no" (GT1): no fact is made of it, and every check that
//! needs the fact refuses. The silence is pretended (`process::pretend`), so nothing here waits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::batch_review::{Outcome, review_candidate};
use super::carry_on::why_refused;
use super::dispatch::{DispatchOptions, dispatch};
use super::git_run::{Base, Found, GitError, RunIntegration, check_target, target_head, verify_landing};
use super::local_run_tests::{Fixture, git, proposal, task};
use super::plans::propose;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use super::review::{Check, ReviewInput, kept_by_git, review_run, run_trusted_checks, trusted_commands};
use super::routing::POLICY_KEY;
use super::runs;
use crate::local::publish::{self, Landing};
use crate::local::work;
use crate::process::Spec;
use crate::process::pretend::{End, in_dir, pretend};
use crate::repo;
use crate::util::{NoEntry, NoRight, TestDir, now_ms, test_dir};
use crate::worktree::answers::staged::{self, ENDS, asked_in, stage};
use crate::worktree::{self, Context, Ended, NoStart, WorktreeError, Worktrees};

const SILENT: &str = "git 没有及时回应";

pub(crate) async fn commit(dir: &Path, name: &str, text: &str) -> String {
    std::fs::write(dir.join(name), text).unwrap();
    git(dir, &["add", "--all"]).await;
    git(dir, &["commit", "-q", "-m", name]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

pub(super) async fn git_project(label: &str) -> TestDir {
    let dir = test_dir(label);
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "T"],
        &["config", "user.email", "t@example.invalid"],
        &["config", "commit.gpgsign", "false"],
        &["config", "core.autocrlf", "false"],
    ] {
        git(&dir, args).await;
    }
    commit(&dir, "说明.txt", "第一版\n").await;
    dir
}

/// The session of a [`Fixture`], moved to a Git project of its own.
pub(super) async fn on_git(label: &str) -> (Fixture, TestDir) {
    let f = Fixture::new(label).await;
    let dir = git_project(&format!("{label}-repo")).await;
    let (sid, path) = (f.session.clone(), dir.to_string_lossy().into_owned());
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, path])?)).await.unwrap();
    (f, dir)
}

/// A project no run can start on: the user reads which case it is and what to do, and a Git that gave no answer
/// is told as neither.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_without_a_start_is_told_as_what_it_is() {
    let (f, dir) = on_git("silent-no-start").await;
    let plain = test_dir("silent-no-start-plain");
    let unborn = test_dir("silent-no-start-unborn");
    git(&unborn, &["init", "-q"]).await;
    let (adrift, shut) = (git_project("silent-no-start-adrift").await, git_project("silent-no-start-shut").await);
    std::fs::remove_file(adrift.join(".git/refs/heads/main")).unwrap();
    let _denied = NoEntry::new(&shut);
    let bare = test_dir("silent-no-start-bare");
    git(&bare, &["clone", "-q", "--bare", &dir.to_string_lossy(), "."]).await;
    let cases = [
        ("run_adrift", adrift.to_path_buf(), NoStart::Adrift.to_string()),
        ("run_shut", shut.to_path_buf(), NoStart::Unread.to_string()),
        ("run_bare", bare.to_path_buf(), NoStart::Storage.to_string()),
        ("run_store", dir.join(".git"), NoStart::Storage.to_string()),
        ("run_plain", plain.to_path_buf(), NoStart::NotGit.to_string()),
        ("run_unborn", unborn.to_path_buf(), NoStart::NoCommit.to_string()),
        ("run_gone", plain.join("gone"), NoStart::Gone.to_string()),
        ("run_silent", dir.to_path_buf(), String::new()),
    ];
    for (run_id, folder, told) in cases {
        let silence = told.is_empty().then(|| pretend(End::TimedOut, in_dir(&dir, &["--symbolic-full-name"])));
        let (sid, path) = (f.session.clone(), folder.to_string_lossy().into_owned());
        f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, path])?)).await.unwrap();
        let record = json!({"sessionId": f.session, "phase": "PREPARING", "threadIds": [], "tasks": [task()]});
        let id = run_id.to_string();
        f.state.db.call(move |conn| runs::save_run(conn, &id, &record)).await.unwrap();
        let options = DispatchOptions { run_id: run_id.into(), ..Default::default() };
        dispatch(&f.state, &f.session, &[task()], "改说明", options).await.unwrap();
        let ids = f.run(run_id).await.unwrap()["threadIds"].clone();
        let sid = f.session.clone();
        let threads = f.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap();
        let line = threads.iter().find(|t| t["id"] == ids[0]).and_then(|t| t["latestLine"].as_str()).unwrap();
        if let Some(silence) = silence {
            assert!(silence.hits() > 0 && line.contains(SILENT), "{line}");
            assert!(["不是 git 项目", "任何提交", "找不到"].iter().all(|no| !line.contains(no)), "{line}");
        } else {
            assert_eq!(line, format!("未启动：{told}"), "{run_id}");
        }
    }
    f.end().await;
}

/// What an approval that could not be checked tells the user: true, complete and in their words.
fn assert_told(message: &str) {
    for part in ["没有开始", "项目没有任何改动", "方案还在", "请在方案卡片上点批准"] {
        assert!(message.contains(part), "{part} missing: {message}");
    }
    for word in ["内部副本", "核对不上", "基线", "sha", "SHA", "不一致", "重新规划", "HEAD"] {
        assert!(!message.contains(word), "{word}: {message}");
    }
}

async fn assert_nothing_started(f: &Fixture, plan: &str) {
    assert_eq!(f.plan(plan).await["status"], "PENDING");
    assert!(f.run(&format!("run_{plan}")).await.is_none(), "an approval without facts was recorded");
    assert!(f.state.orchestrator.registry().all().is_empty(), "something was dispatched");
}

// ---- 1: the facts of an approval ----

// Git's own "no" about a project it could not read: the approval is not used up for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_git_cannot_read_leaves_the_approval_to_be_given_again() {
    let (f, dir) = on_git("damaged-approve").await;
    f.card("plan_a", json!({})).await;
    let branch = dir.join(".git/refs/heads/main");
    let whole = std::fs::read(&branch).unwrap();
    for damage in [String::new(), "0".repeat(40) + "\n", "nonsense\n".into()] {
        std::fs::write(&branch, &damage).unwrap();
        let refused = f.approve("plan_a").await.expect_err("approved without the state of the project");
        assert!(!refused.contains("还没有任何提交"), "{damage:?}: {refused}");
        for part in ["没有开始", "项目没有任何改动", "方案还在", "请在方案卡片上点批准"] {
            assert!(refused.contains(part), "{damage:?}: {part} missing: {refused}");
        }
        assert_nothing_started(&f, "plan_a").await;
    }
    std::fs::write(&branch, whole).unwrap();
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_without_an_answer_records_and_starts_nothing_and_can_be_given_again() {
    let (f, dir) = on_git("silent-approve").await;
    f.card("plan_a", json!({})).await;
    let ends = [
        (End::TimedOut, "没能在时限内核对项目的当前状态"),
        (End::Stopped, "程序正在退出"),
        (End::NotFound, "没有找到 git"),
        (End::Unreadable, "没能确认 git 在不在（读不了文件夹 /shut）"),
        (End::NotStarted, "git 没能正常运行"),
    ];
    for (end, why) in ends {
        let silence = pretend(end, in_dir(&dir, &["--symbolic-full-name"]));
        let refused = f.approve("plan_a").await.expect_err("approved without the state of the project");
        assert!(silence.hits() > 0, "{end:?}");
        assert!(refused.contains(why), "{end:?}: {refused}");
        assert_told(&refused);
        assert_nothing_started(&f, "plan_a").await;
    }
    // The same click again, and git answers.
    f.approve("plan_a").await.unwrap();
    let run = f.run("run_plan_a").await.unwrap();
    assert_eq!(run["phase"], "RUNNING", "{run}");
    assert_eq!(run["originalSha"], json!(git(&dir, &["rev-parse", "HEAD"]).await));
    assert_eq!((&run["originalBranch"], run["repository"].is_string()), (&json!("refs/heads/main"), true));
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_needs_no_approval_waits_as_a_card_when_git_is_silent() {
    let (f, dir) = on_git("silent-auto").await;
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?)).await.unwrap();
    let mut events = f.state.hub.tap_for_test();
    let silence = pretend(End::TimedOut, in_dir(&dir, &["--symbolic-full-name"]));
    propose(&f.state, proposal(&f)).await.unwrap();
    assert_eq!(silence.hits(), 1);
    drop(silence);
    assert!(f.state.orchestrator.registry().all().is_empty(), "something was dispatched");
    let sid = f.session.clone();
    let messages = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let card = messages.iter().find(|m| m["planPayload"].is_object()).unwrap();
    assert_eq!((&card["type"], &card["planPayload"]["status"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING")));
    let mut told = None;
    while let Ok(event) = events.try_recv() {
        if event["type"] == "ERROR" {
            told = event["message"].as_str().map(str::to_string);
        }
    }
    assert_told(&told.expect("the user is told"));
    f.end().await;
}

// Git answers, and what it says is that no run can start: such a plan is not begun by itself either.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_needs_no_approval_waits_as_a_card_where_no_run_can_start() {
    let (f, dir) = on_git("auto-no-start").await;
    git(&dir, &["checkout", "-q", "--detach"]).await;
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?)).await.unwrap();
    propose(&f.state, proposal(&f)).await.unwrap();
    let sid = f.session.clone();
    let (messages, runs) =
        f.state.db.call(move |conn| Ok((repo::list_messages(conn, &sid)?, repo::list_managed_runs(conn, None)?))).await.unwrap();
    let card = messages.iter().find(|m| m["planPayload"].is_object()).unwrap();
    assert_eq!((&card["type"], &card["planPayload"]["status"]), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING")));
    assert!(runs.is_empty(), "{runs:?}");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_folder_is_not_approved_without_an_answer_either() {
    let f = Fixture::new("silent-local").await;
    f.card("plan_a", json!({})).await;
    {
        // Before the copy is up to date there are no facts to ask for; the reason is git's silence too.
        let _silence = pretend(End::TimedOut, in_dir(&f.mirror, &["status"]));
        let refused = f.approve("plan_a").await.unwrap_err();
        assert!(refused.contains(SILENT) && refused.contains("你的文件夹没有改动，请重试"), "{refused}");
        assert_nothing_started(&f, "plan_a").await;
    }
    let silence = pretend(End::TimedOut, in_dir(&f.mirror, &["--symbolic-full-name"]));
    let refused = f.approve("plan_a").await.expect_err("approved without the state of the project");
    assert_told(&refused);
    assert_nothing_started(&f, "plan_a").await;
    // A planning needs the copy to be up to date, not the facts: no false note about an old copy.
    // It is over before the next click: as long as it reads the copy, an approval waits for it.
    assert_eq!(work::planning(&f.state, &f.user.to_string_lossy()).await.unwrap().note, None);
    drop(silence);
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

/// The other answer: git did say where the copy is, and it is not where it was just brought to.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_moved_is_told_as_that_and_not_as_silence() {
    let f = Fixture::new("moved-local").await;
    f.card("plan_a", json!({})).await;
    let (here, mirror) = (in_dir(&f.mirror, &["--symbolic-full-name"]), f.mirror.clone());
    let moved = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = moved.clone();
    // Pretends nothing: the real git answers, after someone else committed to the copy.
    let rule = pretend(End::TimedOut, move |s: &Spec| {
        if here(s) {
            let args = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "x"];
            assert!(std::process::Command::new("git").current_dir(&mirror).args(args).status().unwrap().success());
            seen.fetch_add(1, Ordering::SeqCst);
        }
        false
    });
    let refused = f.approve("plan_a").await.expect_err("approved against a copy that moved");
    assert_eq!((moved.load(Ordering::SeqCst), rule.hits()), (1, 0));
    assert!(refused.contains("核对不上") && !refused.contains("时限") && !refused.contains(SILENT), "{refused}");
    assert_nothing_started(&f, "plan_a").await;
    drop(rule);
    f.end().await;
}

/// The check of the baseline at the start is never passed over: without one on record nothing starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_approval_has_no_baseline_is_not_started() {
    let (f, dir) = on_git("silent-record").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    let branch = json!("refs/heads/main");
    let cases = [
        ("run_none", Value::Null, "批准时没有记下项目的状态"),
        ("run_empty", json!(""), "批准时没有记下项目的状态"),
        ("run_moved", json!("0".repeat(40)), "审批后的仓库或基线已变化"),
        // Such a project has no baseline to record; it keeps its own reason.
        ("run_detached", Value::Null, "项目没有停在分支上"),
    ];
    for (run_id, sha, why) in cases {
        if run_id == "run_detached" {
            git(&dir, &["checkout", "--quiet", "--detach"]).await;
        }
        let record = json!({"sessionId": f.session, "phase": "PREPARING", "threadIds": [], "workspace": dir.to_string_lossy(),
            "originalSha": sha, "originalBranch": branch, "tasks": [task()]});
        let id = run_id.to_string();
        f.state.db.call(move |conn| runs::save_run(conn, &id, &record)).await.unwrap();
        let options = DispatchOptions { run_id: run_id.into(), ..Default::default() };
        dispatch(&f.state, &f.session, &[task()], "改说明", options).await.unwrap();
        let sid = f.session.clone();
        let threads = f.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap();
        let line = threads.iter().filter_map(|t| t["latestLine"].as_str()).find(|l| l.contains(why));
        assert!(line.is_some_and(|l| l.starts_with("未启动")), "{run_id}: {threads:?}");
        assert_ne!(f.run(run_id).await.unwrap()["phase"], "RUNNING", "{run_id}");
    }
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, head);
    // Refused before anything was made of any of them.
    let list = git(&dir, &["worktree", "list", "--porcelain"]).await;
    let left: Vec<&Path> =
        list.lines().filter_map(|l| l.strip_prefix("worktree ")).map(Path::new).filter(|p| p.ends_with("checkout")).collect();
    assert_eq!(left.len(), 0, "a refused run got a candidate: {list}");
    f.end().await;
}

// ---- 2: where the stage before left the project ----

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_is_not_called_a_mismatch_when_git_is_silent() {
    let (f, dir) = on_git("silent-stage").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.card("plan_a", json!({"previousStageSha": head})).await;
    // Asked twice of the same folder: for the facts of the approval, and for the stage before.
    for nth in 0..2 {
        let (here, seen) = (in_dir(&dir, &["--symbolic-full-name"]), AtomicUsize::new(0));
        let silence = pretend(End::TimedOut, move |s: &Spec| here(s) && seen.fetch_add(1, Ordering::SeqCst) == nth);
        let refused = f.approve("plan_a").await.unwrap_err();
        assert_eq!(silence.hits(), 1);
        assert_told(&refused);
        assert!(refused.contains("没能在时限内核对"), "{refused}");
        assert_nothing_started(&f, "plan_a").await;
    }
    for (end, ..) in ENDS {
        let _silence = stage(staged::end(end), asked_in(&dir, &[]));
        let refused = f.approve("plan_a").await.unwrap_err();
        assert!(!refused.contains("不一致") && refused.contains("没有任何改动"), "{end}: {refused}");
        assert_nothing_started(&f, "plan_a").await;
    }
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    // A real mismatch is still one.
    f.card("plan_b", json!({"previousStageSha": "0".repeat(40)})).await;
    assert_eq!(f.approve("plan_b").await, Err("工作区与上阶段交付提交不一致，请重新规划。".into()));
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_of_a_local_folder_is_not_called_a_mismatch_either() {
    let f = Fixture::new("silent-stage-local").await;
    let folder = f.user.to_string_lossy().into_owned();
    let delivered = f.head().await;
    std::fs::write(f.user.join("别的.txt"), "用户改过\n").unwrap();
    drop(work::approve_now(&f.state, &folder).await.unwrap());
    assert_ne!(f.head().await, delivered);
    let hold = work::hold(&f.state, &folder).await.unwrap().unwrap();
    let named = format!("{delivered}^{{commit}}");
    for word in ["rev-parse", &named, "rev-list"] {
        let silence = pretend(End::TimedOut, in_dir(&f.mirror, &[word]));
        let refused = hold.continues(&f.state, &delivered).await.expect_err(word);
        assert!(silence.hits() > 0, "{word}");
        assert_told(&refused);
    }
    assert_eq!(hold.continues(&f.state, &delivered).await, Ok(true));
    assert_eq!(hold.continues(&f.state, &"0".repeat(40)).await, Ok(false));
    drop(hold);
    f.end().await;
}

// ---- 4: the commands and the checks of a review ----

async fn allow_review(f: &Fixture, key: &str) -> Value {
    let policy = json!({"approvedVerificationChecksByWorkspace": {key: ["test"]}, "cliReviewByWorkspace": {key: true}});
    let text = policy.to_string();
    f.state
        .db
        .call(move |conn| {
            Ok(conn.execute("INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 1)", [POLICY_KEY, &text])?)
        })
        .await
        .unwrap();
    policy
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_cannot_read_the_commands_is_blocked_and_merges_nothing() {
    let (f, dir) = on_git("silent-review").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    // Never called: neither review below gets as far as its reviewer.
    f.state.cli_store.write().unwrap().push(
        json!({"id": "claude", "name": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": "/fixture/claude"}),
    );
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (run_ref, _) = f.state.orchestrator.registry().all().remove(0);
    let mut run = run_ref.lock().await;
    let candidate = run.integration.as_ref().unwrap().execution_path.clone();
    let key = run.workspace_key.clone();
    run.policy = allow_review(&f, &key).await;
    run.supervisor_id = "claude".into();
    run.evidence.insert("attempts".into(), json!([{"id": "a", "taskId": "t1", "agentId": "codex", "exitCode": 0, "receipt": "PASSED"}]));

    let blocked = async |run: &mut super::managed::Run| {
        run.evidence.remove("blockReason");
        let outcome = review_candidate(&f.state, run, &head).await.unwrap();
        let Outcome::Done { phase, result, reviewed, keep } = outcome else { panic!("sent back to the members") };
        assert_eq!((phase, reviewed, keep), ("BLOCKED", false, true), "{result}");
        result
    };
    let silence = pretend(End::TimedOut, in_dir(&candidate, &["ls-tree", "package.json"]));
    let result = blocked(&mut run).await;
    // Once for the plan of the preparation and once for the commands.
    assert_eq!(silence.hits(), 2, "a check ran although its command could not be read");
    assert!(result.contains(SILENT) && result.contains("没有合入") && result.contains("没能读到这个项目的检查命令"), "{result}");
    assert_eq!(run.evidence["blockReason"], "REVIEW_GIT_SILENT");
    drop(silence);
    // There really is no command: that is still what the user is told.
    let result = blocked(&mut run).await;
    assert!(!result.contains(SILENT) && result.contains("候选未合入"), "{result}");
    drop(run);
    drop(run_ref);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, head);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_git_gave_no_difference_for_does_not_call_the_difference_too_large() {
    let (f, dir) = on_git("silent-diff").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.state.cli_store.write().unwrap().push(
        json!({"id": "claude", "name": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": "/fixture/claude"}),
    );
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (run_ref, _) = f.state.orchestrator.registry().all().remove(0);
    let mut run = run_ref.lock().await;
    let candidate = run.integration.as_ref().unwrap().execution_path.clone();
    let key = run.workspace_key.clone();
    run.policy = allow_review(&f, &key).await;
    run.supervisor_id = "claude".into();
    run.evidence.insert("attempts".into(), json!([{"id": "a", "taskId": "t1", "agentId": "codex", "exitCode": 0, "receipt": "PASSED"}]));
    let blocked = async |run: &mut super::managed::Run| {
        run.evidence.remove("blockReason");
        let outcome = review_candidate(&f.state, run, &head).await.unwrap();
        let Outcome::Done { phase, result, reviewed, keep } = outcome else { panic!("sent back to the members") };
        assert_eq!((phase, reviewed, keep), ("BLOCKED", false, true), "{result}");
        result
    };
    // The list of the files, their sizes, and the difference itself.
    type Asked = fn(&Spec) -> bool;
    let steps: [(&str, Asked); 3] = [
        ("files", |s| s.args.iter().any(|a| a == "--numstat")),
        ("sizes", |s| s.args.iter().any(|a| a == "-rlz")),
        ("text", |s| s.args.iter().any(|a| a == "--find-renames") && !s.args.iter().any(|a| a == "--numstat")),
    ];
    for (step, asked) in steps {
        for (end, ended, reason) in
            [(End::TimedOut, SILENT, "REVIEW_GIT_SILENT"), (End::NotStarted, "git 没能正常运行", "REVIEW_GIT_FAILED")]
        {
            let here = in_dir(&candidate, &[]);
            let limit = Arc::new(Mutex::new(None));
            let given = limit.clone();
            let silence = pretend(end, move |s: &Spec| {
                let mine = here(s) && asked(s);
                if mine {
                    *given.lock().unwrap() = s.time_limit;
                }
                mine
            });
            let result = blocked(&mut run).await;
            assert_eq!(silence.hits(), 1, "{step}");
            assert_eq!(*limit.lock().unwrap(), Some(Duration::from_secs(15)), "{step}: how long the user waits");
            for part in [ended, "没能读到候选改了什么", "没有合入", "请稍后重新发起"] {
                assert!(result.contains(part), "{step}: {part}: {result}");
            }
            assert!(!result.contains("上限") && !result.contains("不完整"), "{step}: {result}");
            assert_eq!((&run.evidence["blockReason"], &run.evidence["noAnswer"]), (&json!(reason), &json!(true)), "{step}");
        }
    }
    // Git answered, and there is no difference: that is still what the user is told.
    let result = blocked(&mut run).await;
    assert!(result.contains("候选 Git diff 缺失、不完整或超过审核上限"), "{result}");
    // `null`: what is stored of the last time goes too.
    assert_eq!((&run.evidence["blockReason"], &run.evidence["noAnswer"]), (&json!("INCOMPLETE_DIFF"), &Value::Null));
    drop(run);
    drop(run_ref);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, head);
    f.end().await;
}

#[tokio::test]
async fn commands_that_could_not_be_read_are_not_no_commands() {
    let dir = git_project("silent-commands").await;
    let without = git(&dir, &["rev-parse", "HEAD"]).await;
    let with = commit(&dir, "package.json", r#"{"scripts":{"test":"node t"}}"#).await;
    let names = ["test".to_string()];
    assert!(trusted_commands(&dir, &without, &names).await.unwrap().is_empty(), "there really are none");
    assert_eq!(trusted_commands(&dir, &with, &names).await.unwrap().len(), 1);
    super::review::clear_manifest_cache_for(&dir);
    for (end, ended) in [(End::TimedOut, Ended::TimedOut), (End::NotFound, Ended::Missing), (End::NotStarted, Ended::Broken)] {
        let _silence = pretend(end, in_dir(&dir, &["cat-file"]));
        assert_eq!(trusted_commands(&dir, &with, &names).await.unwrap_err().ended, ended);
    }
}

fn review_of(sha: &str, checks: Vec<Check>) -> ReviewInput {
    ReviewInput {
        objective: "目标".into(),
        criteria: vec![("t1:1".into(), "标准".into(), vec!["t1".into()])],
        task_ids: vec!["t1".into()],
        candidate: sha.into(),
        diff: "diff --git a/a b/a\n+x\n".into(),
        diff_truncated: false,
        required: vec!["test".into()],
        checks,
        notes: vec![],
    }
}

#[tokio::test]
async fn a_check_around_a_silent_git_has_no_result_and_says_why() {
    let dir = git_project("silent-checks").await;
    commit(&dir, ".gitignore", "marker\n").await;
    let script = json!({"scripts": {"test": "node -e \"require('fs').writeFileSync('marker','ran')\""}}).to_string();
    let sha = commit(&dir, "package.json", &script).await;
    let names = ["test".to_string()];
    let check = async || run_trusted_checks(&dir, &sha, &sha, &names, &names, |_| true, Duration::from_secs(30)).await.remove(0);
    let base = format!("{sha}^{{commit}}");
    let steps =
        [&["config", "--list"][..], &["--show-toplevel"], &[base.as_str()], &["cat-file"], &["HEAD^{commit}"], &["status"], &["ls-files"]];
    let mut last = None;
    for step in steps {
        let silence = pretend(End::TimedOut, in_dir(&dir, step));
        let got = check().await;
        assert_eq!(silence.hits(), 1, "{step:?}");
        assert_eq!(got.exit_code, None, "{step:?}");
        let why = got.no_answer.clone().unwrap_or_else(|| panic!("{step:?}: {}", got.output));
        assert!(why.contains(SILENT) && why.contains("请重试"), "{step:?}: {why}");
        assert!(!dir.join("marker").exists(), "{step:?}: the check ran");
        last = Some(got);
    }
    // Silent after the check: its result is not known to be the candidate's.
    let (seen, here) = (AtomicUsize::new(0), in_dir(&dir, &["status"]));
    let silence = pretend(End::TimedOut, move |s: &Spec| here(s) && seen.fetch_add(1, Ordering::SeqCst) == 1);
    let after = check().await;
    assert_eq!((silence.hits(), after.exit_code, after.no_answer.is_some()), (1, None, true), "{}", after.output);
    assert!(dir.join("marker").exists());
    drop(silence);

    // The verdict says it too, and no reviewer is asked.
    let last = last.unwrap();
    let why = last.no_answer.clone().unwrap();
    async fn asked() -> Result<String, String> {
        panic!("the reviewer was asked")
    }
    let ask = |_: &'static str, _: String| asked();
    let verdict = review_run(&review_of(&sha, vec![last]), Some(ask), Duration::from_secs(5)).await;
    assert_eq!((verdict.verdict, verdict.reasons[0].message.as_str()), ("BLOCKED", why.as_str()));
    let missing = Check { name: "test".into(), sha: sha.clone(), ..Default::default() };
    let verdict = review_run(&review_of(&sha, vec![missing]), Some(ask), Duration::from_secs(5)).await;
    assert_eq!(verdict.reasons[0].message, "候选提交缺少必需检查的有效执行结果。");

    let ran = check().await;
    assert_eq!((ran.exit_code, ran.no_answer), (Some(0), None), "{}", ran.output);
}

// ---- the same class elsewhere ----

#[tokio::test]
async fn a_run_on_git_tells_silence_from_a_mismatch() {
    let dir = git_project("silent-run").await;
    let first = git(&dir, &["rev-parse", "HEAD"]).await;
    let silent = GitError::NoAnswer(Ended::TimedOut.into());
    {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &["--symbolic-full-name"]));
        assert_eq!(RunIntegration::open(&dir, "run_a").await.err(), Some(silent.clone()), "not a detached HEAD");
    }
    let run = RunIntegration::open(&dir, "run_a").await.unwrap();
    let base = Base {
        workspace: run.workspace.to_string_lossy().into_owned(),
        repository: run.repository.clone(),
        original_branch: run.original_branch.clone(),
        original_sha: first.clone(),
    };
    for word in ["status", "--symbolic-full-name", "worktree"] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &[word]));
        assert_eq!(check_target(&base).await, Err(silent.clone()), "{word}");
    }
    let id = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    let result = git(&dir, &[&id[..], &["commit-tree", "HEAD^{tree}", "-p", &first, "-m", "x"]].concat()).await;
    let commits = format!("{first}^{{commit}}");
    for words in [&[commits.as_str()][..], &["rev-list"], &["status"]] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, words));
        let told = verify_landing(&base, &result).await.unwrap_err().to_string();
        assert!(told.contains(SILENT) && told.contains("没能核对") && !told.contains("对不上"), "{words:?}: {told}");
    }
    assert_eq!(verify_landing(&base, &result).await.unwrap_err().to_string(), "目标仍在基线，请先手动快进到候选提交。");
    let _silence = pretend(End::TimedOut, in_dir(&run.execution_path, &["rev-list"]));
    assert_eq!(run.assert_ready().await, Err(silent), "not a history that does not descend");
    drop(_silence);
    assert_eq!(target_head(&base).await, Ok(first));
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn a_read_back_that_git_did_not_answer_is_not_a_changed_delivery() {
    let dir = git_project("silent-staged").await;
    let first = git(&dir, &["rev-parse", "HEAD"]).await;
    let second = commit(&dir, "新.txt", "x\n").await;
    let blobs: super::readback::Blobs = [("新.txt".to_string(), git(&dir, &["rev-parse", "HEAD:新.txt"]).await)].into();
    for word in ["diff", "--raw"] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &[word]));
        let got = super::readback::verify_staged(&dir, &first, &second, &blobs).await;
        assert_eq!(got, Err(GitError::NoAnswer(Ended::TimedOut.into())), "{word}");
    }
    assert_eq!(super::readback::verify_staged(&dir, &first, &second, &blobs).await, Ok(()));
}

#[tokio::test]
async fn a_merge_that_was_cut_off_is_told_by_where_the_branch_is() {
    let dir = git_project("silent-merge").await;
    let first = git(&dir, &["rev-parse", "HEAD"]).await;
    let data = test_dir("silent-merge-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let run = RunIntegration::open(&dir, "run_m").await.unwrap();
    let child = Worktrees::new(&data).prepare(&db, &dir, "s1", "t1", Some(&first)).await.unwrap();
    std::fs::write(child.execution_path.join("新.txt"), "成员写的\n").unwrap();
    let staged = run.stage(&child, &first, None, None).await.unwrap();
    // Cut off before it did anything.
    let silence = pretend(End::TimedOut, in_dir(&dir, &["merge"]));
    let (merged, note) = run.publish(&staged.sha).await;
    assert!(!merged && note.as_ref().is_some_and(|n| n.contains(SILENT)), "{note:?}");
    assert_eq!((silence.hits(), git(&dir, &["rev-parse", "HEAD"]).await), (1, first));
    drop(silence);
    // Cut off after it was carried out.
    let (here, at, sha) = (in_dir(&dir, &["merge"]), dir.to_path_buf(), staged.sha.clone());
    let silence = pretend(End::TimedOut, move |s: &Spec| {
        here(s) && {
            let done = std::process::Command::new("git").current_dir(&at).args(["merge", "-q", "--ff-only", &sha]).status().unwrap();
            done.success()
        }
    });
    assert_eq!(run.publish(&staged.sha).await, (true, None));
    assert_eq!((silence.hits(), git(&dir, &["rev-parse", "HEAD"]).await), (1, staged.sha.clone()));
    drop(silence);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn a_member_gets_its_own_folder_or_none_when_git_is_silent() {
    let dir = git_project("silent-tree").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    let data = test_dir("silent-tree-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    for words in [&["--is-inside-work-tree"][..], &["--symbolic-full-name"], &["--git-common-dir"]] {
        for base in [Some(head.as_str()), None] {
            let silence = pretend(End::TimedOut, in_dir(&dir, words));
            let got = trees.prepare(&db, &dir, "s1", "t1", base).await;
            assert!(silence.hits() > 0, "{words:?}");
            // Never "not a Git project", and never the user's own folder instead.
            let told = got.expect_err("a folder was handed out").to_string();
            assert!(told.contains(SILENT), "{words:?} {base:?}: {told}");
        }
    }
    // A change of the metadata whose turn is not known does not run beside another one.
    let silence = pretend(End::TimedOut, in_dir(&dir, &["--git-common-dir"]));
    let made = worktree::git(&dir, &["branch", "other"]).await;
    assert_eq!((made.ok, Some(made.ended), silence.hits()), (false, Some(Ended::TimedOut), 1));
    drop(silence);
    assert_eq!(git(&dir, &["branch", "--list", "other"]).await, "");
    // The real "no" is still one.
    let plain = test_dir("silent-tree-plain");
    assert_eq!(trees.prepare(&db, &plain, "s1", "t2", Some(&head)).await, Err(WorktreeError::NoStart(NoStart::NotGit)));
    assert_eq!(trees.prepare(&db, &plain, "s1", "t2", None).await, Err(WorktreeError::NoStart(NoStart::NotGit)));
    db.close();
}

#[tokio::test]
async fn work_whose_files_could_not_be_read_is_neither_accepted_nor_sent_back() {
    let dir = git_project("silent-receipt").await;
    std::fs::write(dir.join("新.txt"), "成员写的\n").unwrap();
    let ctx = Context { is_git_worktree: true, workspace_path: dir.to_path_buf(), execution_path: dir.to_path_buf(), ..Default::default() };
    let thread = json!({"id": "t", "title": "写入", "attempt": 1, "maxAttempts": 3});
    let task = json!({"role": "implement", "targetFiles": ["新.txt"], "writeScope": ["新.txt"]});
    let trees = Worktrees::new(&dir);
    let receipt = async || {
        let input = ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(&ctx),
            exit: &Exit { code: Some(0), timed_out: false, started: true },
            log: "写好了",
            aborted: false,
            checkpoint: false,
            started_at: now_ms() - 500,
            agent: "claude",
            goal: "写入",
            prior: &[],
            assistant: "写好了",
        };
        receipt_with(input, &trees, ReceiptMeta { timeout_s: 600, ..Default::default() }).await
    };
    for words in [&["ls-files"][..], &["-N"], &["--numstat"], &["--name-status"], &["--unified=3"]] {
        let silence = pretend(End::TimedOut, in_dir(&dir, words));
        let got = receipt().await;
        assert_eq!(silence.hits(), 1, "{words:?}");
        assert_eq!(got["status"], "FAILED", "{words:?}: {got}");
        let told = got["summary"].as_str().unwrap();
        assert!(told.contains(SILENT) && !told.contains("交付核验未通过"), "{words:?}: {told}");
        assert_eq!(std::fs::read_to_string(dir.join("新.txt")).unwrap(), "成员写的\n", "{words:?}");
    }
    let got = receipt().await;
    assert_eq!((&got["filesChanged"], &got["files"][0]["path"]), (&json!(1), &json!("新.txt")), "{got}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_that_could_not_be_checked_is_not_called_a_changed_copy() {
    let f = Fixture::new("silent-land").await;
    let run = f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
    let text = |key: &str| run[key].as_str().unwrap().to_string();
    let base = Base {
        workspace: text("workspace"),
        repository: text("repository"),
        original_branch: text("originalBranch"),
        original_sha: text("originalSha"),
    };
    let path = PathBuf::from(text("candidatePath"));
    let integration = RunIntegration::reconnect(&base, &path, &text("candidateBranch"), &text("candidateSha")).await.unwrap();
    let mut stored: Map<String, Value> = run.as_object().unwrap().clone();
    stored.insert("runId".into(), json!("run_plan_a"));
    let stored = Value::Object(stored);
    let silence = pretend(End::TimedOut, in_dir(&f.mirror, &["--symbolic-full-name"]));
    let Landing::Waiting(record) = publish::land(&f.state, &integration, &stored, None, async { None }, || false).await else {
        panic!("written")
    };
    assert!(silence.hits() > 0);
    let told = record["message"].as_str().unwrap();
    assert!(told.contains(SILENT) && told.contains("你的文件夹保持原样") && !told.contains("不一样了"), "{told}");
    drop(silence);
    // Silent a step later, when the result or its contents are read from the copy: nothing is known to be wrong with it.
    for word in ["--raw", "--batch"] {
        let silence = pretend(End::TimedOut, in_dir(&f.mirror, &[word]));
        let Landing::Waiting(record) = publish::land(&f.state, &integration, &stored, None, async { None }, || false).await else {
            panic!("written")
        };
        assert!(silence.hits() > 0, "{word}");
        let told = record["message"].as_str().unwrap();
        assert!(told.contains(SILENT) && told.contains("你的文件夹保持原样") && told.contains("再试一次"), "{word}: {told}");
        assert!(!told.contains("出了问题") && !told.contains("git 失败"), "{word}: {told}");
    }
    assert_eq!(std::fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");
    git(&f.mirror, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "x"]).await;
    let Landing::Waiting(record) = publish::land(&f.state, &integration, &stored, None, async { None }, || false).await else {
        panic!("written")
    };
    assert!(record["message"].as_str().unwrap().contains("程序里保存的那一份和派工时不一样了"), "{record}");
    drop(integration);
    f.finished().await;
}

// ---- what the acceptance found nobody watching ----

#[tokio::test(flavor = "multi_thread")]
async fn a_preparation_git_did_not_answer_is_not_a_missing_dependency() {
    let (f, dir) = on_git("silent-prepare").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.state.cli_store.write().unwrap().push(
        json!({"id": "claude", "name": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": "/fixture/claude"}),
    );
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let (run_ref, _) = f.state.orchestrator.registry().all().remove(0);
    let mut run = run_ref.lock().await;
    let candidate = run.integration.as_ref().unwrap().execution_path.to_string_lossy().into_owned();
    let key = run.workspace_key.clone();
    run.policy = allow_review(&f, &key).await;
    run.supervisor_id = "claude".into();
    run.evidence.insert("attempts".into(), json!([{"id": "a", "taskId": "t1", "agentId": "codex", "exitCode": 0, "receipt": "PASSED"}]));
    let data = f.state.data_dir.clone();
    let child = Worktrees::new(&data).prepare(&f.state.db, &dir, &f.session, "t9", Some(&head)).await.unwrap();
    std::fs::write(child.execution_path.join("新.txt"), "成员写的\n").unwrap();
    let sha = run.integration.as_ref().unwrap().stage(&child, &head, None, None).await.unwrap().sha;
    super::preflight::set_prepare_lock(&run.run_id, "any");
    let silence = pretend(End::TimedOut, move |s: &Spec| s.args.iter().any(|a| a == "clone") && s.args.contains(&candidate));
    let outcome = review_candidate(&f.state, &mut run, &sha).await.unwrap();
    let Outcome::Done { phase, result, .. } = outcome else { panic!("sent back to the members") };
    assert_eq!(silence.hits(), 1, "{result}");
    drop(silence);
    assert_eq!(phase, "BLOCKED", "{result}");
    assert_eq!(run.evidence["blockReason"], "REVIEW_GIT_SILENT", "{result}");
    assert!(result.contains("没有在时限内完成") && !result.contains("缺少已声明的依赖"), "{result}");
    assert_eq!(run.evidence.get("noAnswer"), Some(&json!(true)));
    drop(run);
    drop(run_ref);
    f.end().await;
}

/// Asked to go on with a delivery, and Git does not say whether anything was changed: that is not "nothing was changed".
#[tokio::test]
async fn work_that_could_not_be_read_is_not_told_as_left_as_it_was() {
    let dir = git_project("silent-kept").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: dir.to_path_buf(),
        execution_path: dir.to_path_buf(),
        base_commit: Some(head),
        ..Default::default()
    };
    let trees = Worktrees::new(&dir);
    let receipt = async || {
        let input = ReceiptInput {
            thread: &json!({"id": "t", "title": "写入", "attempt": 1, "maxAttempts": 3}),
            task: &json!({"role": "implement", "targetFiles": ["说明.txt"], "writeScope": ["说明.txt"]}),
            ctx: Some(&ctx),
            exit: &Exit { code: Some(0), timed_out: false, started: true },
            log: "写好了",
            aborted: false,
            checkpoint: false,
            started_at: now_ms() - 500,
            agent: "claude",
            goal: "写入",
            prior: &[],
            assistant: "写好了",
        };
        let kept = Some(super::carry_on::Kept { cut: true });
        receipt_with(input, &trees, ReceiptMeta { timeout_s: 600, kept, going_on: true, ..Default::default() }).await
    };
    for words in [&["ls-files"][..], &["--numstat"], &["--name-status"]] {
        let silence = pretend(End::TimedOut, in_dir(&dir, words));
        let got = receipt().await;
        assert!(silence.hits() > 0, "{words:?}");
        let told = got["summary"].as_str().unwrap();
        assert_eq!(got["status"], "FAILED", "{words:?}: {told}");
        assert!(told.contains(SILENT) && !told.contains("沿用") && got["unfinished"].is_null(), "{words:?}: {got}");
    }
    let got = receipt().await;
    assert_eq!((&got["status"], got["unfinished"].is_string()), (&json!("PASSED"), true), "{got}");
    assert!(got["summary"].as_str().unwrap().contains("沿用之前的交付"), "{got}");
}

/// What a "go on" asks of a candidate and of a member's folder: without an answer it is neither there nor changed.
#[tokio::test(flavor = "multi_thread")]
async fn whether_a_candidate_stands_is_not_known_without_an_answer() {
    let dir = git_project("silent-stands").await;
    let candidate = RunIntegration::open(&dir, "run_stands").await.unwrap();
    let head = candidate.original_head.clone();
    let unchecked = |found: &Found| matches!(found, Found::Unchecked(why) if why.contains(SILENT));
    assert_eq!((candidate.is_there().await, candidate.on_its_branch().await), (Found::There, Found::There));
    {
        let silence = pretend(End::TimedOut, in_dir(&candidate.execution_path, &[]));
        assert!(unchecked(&candidate.is_there().await) && silence.hits() > 0);
        let _all = pretend(End::TimedOut, in_dir(&dir, &[]));
        let found = candidate.on_its_branch().await;
        assert!(unchecked(&found), "{found:?}");
        let silent = GitError::NoAnswer(Ended::TimedOut.into());
        let told = why_refused(&candidate, &silent).await;
        assert!(told.contains(SILENT) && told.contains("不是交付本身的问题") && !told.contains("对不上"), "{told}");
        let told = why_refused(&candidate, &GitError::Failed("hook `no`".into())).await;
        assert!(told.contains("hook 'no'") && !told.contains("对不上"), "nobody knows of the candidate: {told}");
    }
    let unclean = GitError::Unclean { head: "a".into() };
    for (error, says) in [(GitError::NoStart(NoStart::Unread), "读不了这个文件夹"), (unclean, "没提交的改动")] {
        let told = why_refused(&candidate, &error).await;
        assert!(told.contains(says) && !told.contains("对不上"), "{told}");
    }

    let data = test_dir("silent-stands-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let ctx = trees.prepare(&db, &dir, "s1", "t1", Some(&head)).await.unwrap();
    assert_eq!(trees.untouched(&ctx).await, Ok(true));
    for words in [&["status"][..], &["rev-parse"]] {
        let _silence = pretend(End::TimedOut, in_dir(&ctx.execution_path, words));
        assert!(trees.untouched(&ctx).await.is_err(), "{words:?}");
        trees.cleanup_untouched(&ctx).await;
        assert!(ctx.execution_path.exists(), "{words:?}: cleared without an answer");
    }
    std::fs::write(ctx.execution_path.join("新.txt"), "x\n").unwrap();
    assert_eq!(trees.untouched(&ctx).await, Ok(false));
    trees.cleanup_untouched(&ctx).await;
    assert!(ctx.execution_path.join("新.txt").exists());
    std::fs::remove_file(ctx.execution_path.join("新.txt")).unwrap();
    trees.cleanup_untouched(&ctx).await;
    assert!(!ctx.execution_path.exists(), "nothing in it is anybody's");
    db.close();

    commit(&candidate.execution_path, "别人.txt", "x\n").await;
    assert_eq!((candidate.is_there().await, candidate.on_its_branch().await), (Found::Changed, Found::There));
    git(&dir, &["worktree", "remove", "--force", &candidate.execution_path.to_string_lossy()]).await;
    git(&dir, &["branch", "-D", &candidate.candidate_branch]).await;
    assert_eq!((candidate.is_there().await, candidate.on_its_branch().await), (Found::Changed, Found::Changed));
}

/// The receipt of a member that wrote `新.txt` in a work tree of its own; the folder it was in.
async fn receipt_of_member(label: &str, spoil: impl Fn(&Path) -> Option<crate::process::pretend::Pretend>) -> (Value, bool) {
    let dir = git_project(label).await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    let data = test_dir(&format!("{label}-data"));
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let ctx = trees.prepare(&db, &dir, "s1", "t1", Some(&head)).await.unwrap();
    std::fs::write(ctx.execution_path.join("新.txt"), "成员写的\n").unwrap();
    let _spoilt = spoil(&ctx.execution_path);
    let input = ReceiptInput {
        thread: &json!({"id": "t", "title": "写入", "attempt": 1, "maxAttempts": 3}),
        task: &json!({"role": "implement", "targetFiles": ["新.txt"], "writeScope": ["新.txt"]}),
        ctx: Some(&ctx),
        exit: &Exit { code: Some(0), timed_out: false, started: true },
        log: "写好了",
        aborted: false,
        checkpoint: false,
        started_at: now_ms() - 500,
        agent: "claude",
        goal: "写入",
        prior: &[],
        assistant: "写好了",
    };
    let got = receipt_with(input, &trees, ReceiptMeta { timeout_s: 600, ..Default::default() }).await;
    db.close();
    (got, std::fs::read_to_string(ctx.execution_path.join("新.txt")).is_ok_and(|text| text == "成员写的\n"))
}

#[tokio::test]
async fn a_members_folder_that_could_not_be_read_is_kept() {
    let silent = |tree: &Path| Some(pretend(End::TimedOut, in_dir(tree, &["--numstat"])));
    let (got, kept) = receipt_of_member("silent-member", silent).await;
    let told = got["summary"].as_str().unwrap();
    assert!(told.contains(SILENT) && told.contains("改动还留在它的工作目录里"), "{told}");
    assert!(kept, "said to be kept, and removed");
}

// Git runs to its end and says that something is wrong: no answer about the files either.
#[tokio::test]
async fn a_list_of_changes_git_could_not_make_is_not_no_changes() {
    let broken = |tree: &Path| {
        let link = std::fs::read_to_string(tree.join(".git")).unwrap();
        std::fs::write(Path::new(link.trim().strip_prefix("gitdir: ").unwrap()).join("index"), "broken").unwrap();
        None
    };
    let (got, kept) = receipt_of_member("broken-member", broken).await;
    let told = got["summary"].as_str().unwrap();
    assert_eq!(got["status"], "FAILED", "{got}");
    assert!(told.contains("git 报告了错误") && told.contains("没能核对成员改了哪些文件") && kept, "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_folder_that_is_gone_is_not_called_a_silent_git() {
    let (f, dir) = on_git("gone-stage").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.card("plan_a", json!({"previousStageSha": head})).await;
    std::fs::remove_dir_all(&*dir).unwrap();
    let refused = f.approve("plan_a").await.unwrap_err();
    assert!(refused.contains("不一致") && !refused.contains("git"), "{refused}");
    assert_nothing_started(&f, "plan_a").await;
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_in_a_folder_that_cannot_be_read_waits_for_it() {
    let (f, dir) = on_git("shut-stage").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.card("plan_a", json!({"previousStageSha": head})).await;
    {
        let _denied = NoEntry::new(&dir);
        let refused = f.approve("plan_a").await.unwrap_err();
        assert!(refused.contains(&NoStart::Unread.to_string()) && !refused.contains("重新规划"), "{refused}");
        assert_nothing_started(&f, "plan_a").await;
    }
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

#[tokio::test]
async fn a_branch_is_not_deleted_out_of_turn() {
    let dir = git_project("silent-delete").await;
    git(&dir, &["branch", "other"]).await;
    let silence = pretend(End::TimedOut, in_dir(&dir, &["--git-common-dir"]));
    let done = worktree::delete_branch(&dir, "other", None, Duration::from_secs(30)).await;
    assert_eq!((done.ok, Some(done.ended), silence.hits()), (false, Some(Ended::TimedOut), 1));
    drop(silence);
    assert_eq!(git(&dir, &["branch", "--list", "other"]).await.trim(), "other");
    assert!(worktree::delete_branch(&dir, "other", None, Duration::from_secs(30)).await.ok);
    assert_eq!(git(&dir, &["branch", "--list", "other"]).await, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_at_the_copy_that_failed_says_why() {
    let f = Fixture::new("silent-look").await;
    let run = f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
    let silence = pretend(End::TimedOut, in_dir(&f.mirror, &["diff", "--raw"]));
    assert_eq!(crate::local::drift::user_changed(&run).await, Err(crate::local::drift::Unseen::NoAnswer(SILENT.into())));
    assert_eq!(silence.hits(), 1);
    // The board does not say then that the user changed something.
    let live = super::delivery::live(&run).await;
    assert_eq!((&live["reason"], &live["integration"]), (&json!("TARGET_UNKNOWN"), &json!("unknown")), "{live}");
    drop(silence);
    assert_eq!(super::delivery::live(&run).await["reason"], "AWAITING_MERGE");
    // The copy's own questions: silence is an error, never "nothing is different".
    let (from, to) = (run["originalSha"].as_str().unwrap(), run["candidateSha"].as_str().unwrap());
    assert!(!crate::local::mirror::out::changes(&f.mirror, from, to).await.unwrap().is_empty());
    for (end, why) in [(End::TimedOut, SILENT), (End::Stopped, "程序正在退出"), (End::NotStarted, "git 没能正常运行")] {
        let silence = pretend(end, in_dir(&f.mirror, &["diff", "--raw"]));
        let told = crate::local::mirror::out::changes(&f.mirror, from, to).await.unwrap_err().to_string();
        assert!(told.contains("git diff: ") && told.contains(why), "{told}");
        assert_eq!(silence.hits(), 1);
    }
    // A git that cannot even be started: its folder is not there.
    let area = crate::local::mirror::Area::new(f.mirror.parent().unwrap(), &f.user).unwrap();
    let away = f.mirror.with_extension("away");
    std::fs::rename(&f.mirror, &away).unwrap();
    let failed = crate::local::mirror::out::export(&area, &["0".repeat(40)].into()).await.unwrap_err();
    std::fs::rename(&away, &f.mirror).unwrap();
    assert!(format!("{failed:?}").contains("git cat-file: git 没能正常运行"), "{failed:?}");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_was_not_checked_says_nothing_wrong_when_another_one_went_through() {
    let (f, dir) = on_git("silent-two").await;
    f.card("plan_a", json!({})).await;
    // The first click waits for its answer until the second one has started the plan.
    let (here, asked) = (in_dir(&dir, &["--symbolic-full-name"]), AtomicUsize::new(0));
    let (state, sid) = (f.state.clone(), f.session.clone());
    let silence = pretend(End::TimedOut, move |s: &Spec| {
        here(s)
            && asked.fetch_add(1, Ordering::SeqCst) == 0
            && {
                let conn = rusqlite::Connection::open(state.data_dir.join("history.db")).unwrap();
                let set = "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.status', 'APPROVED') WHERE session_id = ?1 AND plan_payload_json IS NOT NULL";
                assert_eq!(conn.execute(set, [&sid]).unwrap(), 1);
                true
            }
    });
    assert_eq!(f.approve("plan_a").await, Ok(()));
    assert_eq!(silence.hits(), 1);
    drop(silence);
    f.end().await;
}

// ---- silent at the start of a run nobody had to approve (one with a card: `take_back_tests.rs`) ----

/// A plan that needs no approval starts by itself; its run.
async fn begun_by_itself(f: &Fixture) -> String {
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?)).await.unwrap();
    propose(&f.state, proposal(f)).await.unwrap();
    let runs = f.state.db.call(|conn| repo::list_managed_runs(conn, None)).await.unwrap();
    assert_eq!(runs.len(), 1);
    runs[0]["runId"].as_str().unwrap().to_string()
}

/// The end of a run that is stored and given back: until then the recovery list does not show it, and refuses a click.
async fn stored_end(f: &Fixture, id: &str) -> Value {
    for _ in 0..600 {
        let run = f.run(id).await.unwrap();
        let over = f.state.orchestrator.registry().run(id).is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst));
        if over && run["settled"] == true {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not end: {}", f.run(id).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_by_itself_that_could_not_ask_where_the_project_is_can_be_gone_on_with() {
    for moved in [false, true] {
        let (f, dir) = on_git(&format!("silent-open-{moved}")).await;
        let silence = pretend(End::TimedOut, in_dir(&dir, &["--show-toplevel"]));
        let id = begun_by_itself(&f).await;
        let run = stored_end(&f, &id).await;
        assert_eq!(silence.hits(), 1);
        drop(silence);
        assert_eq!((&run["phase"], &run["interruptedPhase"]), (&json!("INTERRUPTED"), &json!("PREPARING")), "{run}");
        let told = run["summary"].as_str().unwrap();
        for part in [SILENT, "还没有开始", "项目的文件没有任何改动", "继续剩余任务"] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert_eq!(git(&dir, &["branch", "--list", "agentoffice/*"]).await, "", "something was made");
        let shown = f.preview_of(&id).await;
        assert_eq!(shown["actions"], json!(["end", "resume"]), "{shown}");
        if moved {
            commit(&dir, "用户.txt", "x\n").await;
            let refused = f.click_on(&id, "resume").await.unwrap_err().message;
            assert!(refused.contains("原目标已前进"), "{refused}");
        } else {
            f.click_on(&id, "resume").await.unwrap();
            let run = f.run(&id).await.unwrap();
            assert_eq!((&run["phase"], &run["originalSha"]), (&json!("RUNNING"), &json!(git(&dir, &["rev-parse", "HEAD"]).await)));
            assert_eq!(f.state.orchestrator.registry().all().len(), 1);
        }
        f.end().await;
    }
}

// Cut off while the candidate was being made: what may be left of it has a name of its own and is in nobody's way.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_by_itself_whose_candidate_was_cut_off_can_be_gone_on_with() {
    let (f, dir) = on_git("silent-add").await;
    let silence = pretend(End::TimedOut, in_dir(&dir, &["worktree", "add"]));
    let id = begun_by_itself(&f).await;
    let run = stored_end(&f, &id).await;
    assert_eq!((silence.hits(), &run["phase"], &run["interruptedPhase"]), (1, &json!("INTERRUPTED"), &json!("PREPARING")), "{run}");
    drop(silence);
    assert!(run["summary"].as_str().unwrap().contains(SILENT), "{run}");
    assert_eq!(f.preview_of(&id).await["actions"], json!(["end", "resume"]));
    f.click_on(&id, "resume").await.unwrap();
    assert_eq!(f.run(&id).await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

// ---- an approval is used up only by a run that starts ----

/// The path of a loose object of the project.
async fn object(dir: &Path, name: &str) -> PathBuf {
    let id = git(dir, &["rev-parse", name]).await;
    dir.join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// Its bytes, after they were taken away.
fn emptied(file: &Path) -> Vec<u8> {
    let whole = std::fs::read(file).unwrap();
    // Git writes them read-only.
    std::fs::remove_file(file).unwrap();
    std::fs::write(file, "").unwrap();
    whole
}

fn put_back(file: &Path, whole: Vec<u8>) {
    std::fs::remove_file(file).unwrap();
    std::fs::write(file, whole).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_whose_commit_cannot_be_read_leaves_the_approval_to_be_given_again() {
    for scene in ["damaged", "lender gone", "index unread"] {
        let (f, dir) = on_git("lost-approve").await;
        f.card("plan_a", json!({})).await;
        let (objects, lent, away) = (dir.join(".git/objects"), dir.join(".git/lent"), dir.join(".git/away"));
        let commit = object(&dir, "HEAD").await;
        let (mut whole, mut denied) = (vec![], None);
        match scene {
            "damaged" => whole = emptied(&commit),
            "lender gone" => {
                std::fs::rename(&objects, &away).unwrap();
                std::fs::create_dir_all(objects.join("info")).unwrap();
                std::fs::write(objects.join("info/alternates"), format!("{}\n", lent.to_string_lossy().replace('\\', "/"))).unwrap();
            }
            _ => {
                git(&dir, &["repack", "-a", "-d", "-q"]).await;
                let mut files = std::fs::read_dir(objects.join("pack")).unwrap().map(|e| e.unwrap().path());
                denied = Some(NoRight::new(&files.find(|p| p.extension().is_some_and(|e| e == "idx")).unwrap()));
            }
        }
        for _ in 0..2 {
            let refused = f.approve("plan_a").await.expect_err(scene);
            for part in ["没有开始", "项目没有任何改动", "方案还在", "请在方案卡片上点批准"] {
                assert!(refused.contains(part), "{scene}: {part} missing: {refused}");
            }
            assert_nothing_started(&f, "plan_a").await;
        }
        match scene {
            "damaged" => put_back(&commit, whole),
            "lender gone" => std::fs::rename(&away, &lent).unwrap(),
            _ => drop(denied),
        }
        f.approve("plan_a").await.unwrap();
        assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING", "{scene}");
        if scene == "lender gone" {
            // Beside borrowed objects no remark of Git is set aside, one about this computer's settings neither.
            std::fs::remove_dir_all(&objects).unwrap();
            std::fs::rename(&lent, &objects).unwrap();
        }
        f.end().await;
    }
}

// The commit can be read and a file of it cannot: only making the candidate finds that out.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_by_itself_whose_candidate_could_not_be_made_can_be_gone_on_with() {
    let (f, dir) = on_git("lost-file").await;
    let file = object(&dir, "HEAD:说明.txt").await;
    let whole = emptied(&file);
    let id = begun_by_itself(&f).await;
    for again in [false, true] {
        if again {
            // Nothing was put right: the same end, and the way on is still there.
            f.click_on(&id, "resume").await.unwrap();
        }
        let run = stored_end(&f, &id).await;
        assert_eq!((&run["phase"], &run["interruptedPhase"]), (&json!("INTERRUPTED"), &json!("PREPARING")), "{again}: {run}");
        let told = run["summary"].as_str().unwrap();
        for part in ["git worktree 没有做成", "还没有开始", "项目的文件没有任何改动", "继续剩余任务"] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert_eq!(f.preview_of(&id).await["actions"], json!(["end", "resume"]));
    }
    put_back(&file, whole);
    f.click_on(&id, "resume").await.unwrap();
    let run = f.run(&id).await.unwrap();
    assert_eq!((&run["phase"], &run["originalSha"]), (&json!("RUNNING"), &json!(git(&dir, &["rev-parse", "HEAD"]).await)));
    f.end().await;
}

// Git warns at every command there, and with borrowed objects no such warning can be set aside: the run would not get
// one "no" out of it. That is found out before the approval, not in the middle of the work.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_can_never_say_no_is_not_approved() {
    let (f, dir) = on_git("never-no").await;
    let (objects, lent) = (dir.join(".git/objects"), dir.join(".git/lent"));
    std::fs::rename(&objects, &lent).unwrap();
    std::fs::create_dir_all(objects.join("info")).unwrap();
    std::fs::write(objects.join("info/alternates"), "../lent\n").unwrap();
    git(&dir, &["config", "core.fsyncMethod", "no-such-method"]).await;
    f.card("plan_a", json!({})).await;
    let refused = f.approve("plan_a").await.unwrap_err();
    for part in ["fsyncMethod", "没有开始", "方案还在", "请在方案卡片上点批准"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert_nothing_started(&f, "plan_a").await;
    // Borrowed objects alone are no reason, nor is the warning alone.
    let plain = std::fs::read(dir.join(".git/config")).unwrap();
    git(&dir, &["config", "--unset", "core.fsyncMethod"]).await;
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    f.end().await;
    let (f, dir) = on_git("warned-no").await;
    std::fs::write(dir.join(".git/config"), plain).unwrap();
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    // While git warns nobody can tell what is in the candidate, and it would stay.
    git(&dir, &["config", "--unset", "core.fsyncMethod"]).await;
    f.end().await;
}

// What is below what cannot be asked of a history that is cut off, and a run asks that before it can deliver.
#[tokio::test(flavor = "multi_thread")]
async fn a_shallow_clone_is_not_approved_before_it_has_its_history() {
    let (f, dir) = on_git("shallow").await;
    commit(&dir, "二.txt", "x\n").await;
    let cut = dir.join(".git/shallow");
    std::fs::write(&cut, git(&dir, &["rev-parse", "HEAD"]).await + "\n").unwrap();
    f.card("plan_a", json!({})).await;
    let refused = f.approve("plan_a").await.unwrap_err();
    for part in ["浅克隆", "git fetch --unshallow", "方案还在", "请在方案卡片上点批准"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert_nothing_started(&f, "plan_a").await;
    std::fs::remove_file(&cut).unwrap();
    f.approve("plan_a").await.unwrap();
    f.end().await;
}

// Not on a branch, with a stage before it: the commit that stage left is not where the project is.
#[tokio::test(flavor = "multi_thread")]
async fn a_next_stage_does_not_go_on_from_a_branch_at_no_commit() {
    let (f, dir) = on_git("stage-adrift").await;
    let delivered = git(&dir, &["rev-parse", "HEAD"]).await;
    f.card("plan_a", json!({"previousStageSha": delivered})).await;
    std::fs::remove_file(dir.join(".git/refs/heads/main")).unwrap();
    let refused = f.approve("plan_a").await.unwrap_err();
    assert!(refused.contains("上阶段交付提交不一致"), "{refused}");
    assert_nothing_started(&f, "plan_a").await;
    f.end().await;
}

// No run can start on such a folder, so no approval is used up for it either.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_without_a_start_leaves_the_approval_to_be_given_again() {
    let (f, dir) = on_git("no-start-approve").await;
    f.card("plan_a", json!({})).await;
    let store = dir.join(".git");
    let aside = dir.join("aside");
    let refused = async |why: &str| {
        let refused = f.approve("plan_a").await.expect_err(why);
        for part in [why, "没有开始", "方案还在", "点批准"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert_nothing_started(&f, "plan_a").await;
    };
    git(&dir, &["checkout", "-q", "--detach"]).await;
    refused("没有停在分支上").await;
    git(&dir, &["checkout", "-q", "main"]).await;
    {
        let _denied = NoEntry::new(&dir);
        refused(&NoStart::Unread.to_string()).await;
    }
    let branch = store.join("refs/heads/main");
    let whole = std::fs::read(&branch).unwrap();
    std::fs::remove_file(&branch).unwrap();
    refused(&NoStart::Adrift.to_string()).await;
    std::fs::write(&branch, whole).unwrap();
    let to = async |folder: PathBuf| {
        let (sid, path) = (f.session.clone(), folder.to_string_lossy().into_owned());
        f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, path])?)).await.unwrap();
    };
    to(store.clone()).await;
    refused(&NoStart::Storage.to_string()).await;
    to(dir.to_path_buf()).await;
    std::fs::rename(&store, &aside).unwrap();
    refused(&NoStart::NotGit.to_string()).await;
    git(&dir, &["init", "-q", "-b", "main"]).await;
    refused(&NoStart::NoCommit.to_string()).await;
    std::fs::remove_dir_all(&store).unwrap();
    std::fs::rename(&aside, &store).unwrap();
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_without_an_answer_is_not_called_a_failed_check_later() {
    let f = Fixture::new("silent-later").await;
    f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
    let blocked = async |silent: bool| {
        let mut run = f.run("run_plan_a").await.unwrap();
        for (key, value) in [("phase", json!("BLOCKED")), ("blockReason", json!("INSUFFICIENT_EVIDENCE")), ("noAnswer", json!(silent))] {
            run[key] = value;
        }
        run["review"] = json!({"sha": "x", "passed": false, "checks": [], "reasons": ["停在这里"]});
        f.state.db.call(move |conn| runs::save_run(conn, "run_plan_a", &run)).await.unwrap();
        f.preview().await["reason"].as_str().unwrap().to_string()
    };
    let told = blocked(true).await;
    assert!(told.contains("git 没有给出结果") && told.contains("并不是检查没通过"), "{told}");
    assert!(blocked(false).await.starts_with("检查未通过"));
    f.finished().await;
}

#[tokio::test]
async fn a_preview_git_gave_no_answer_to_is_not_a_failed_one() {
    let dir = git_project("silent-preview").await;
    let first = git(&dir, &["rev-parse", "HEAD"]).await.trim().to_string();
    let attempt = dir.join(".agentoffice/attempt");
    git(&dir, &["worktree", "add", "-q", "-b", "agentoffice/task", &attempt.to_string_lossy()]).await;
    std::fs::write(attempt.join("说明.txt"), "第二版\n").unwrap();
    let place = dir.to_string_lossy().into_owned();
    let repository = dir.join(".git").to_string_lossy().into_owned();
    let base = Base { workspace: place, repository, original_branch: "refs/heads/main".into(), original_sha: first.clone() };
    let look = async || {
        super::git_run::inspect_attempt(&super::git_run::Answers::never_reused(), &base, &attempt, "agentoffice/task", &first).await
    };
    assert!(look().await.unwrap().1.contains("第二版"));
    for (end, ended) in [(End::TimedOut, Ended::TimedOut), (End::Stopped, Ended::Stopped), (End::NotStarted, Ended::Broken)] {
        let silence = pretend(end, in_dir(&attempt, &["diff", "--no-color"]));
        assert!(matches!(look().await, Err(GitError::NoAnswer(no)) if no.ended == ended));
        assert_eq!(silence.hits(), 1);
    }
}

/// A check git was silent around: the card names git, and a git that failed is not called a silent one.
#[tokio::test]
async fn a_check_without_a_result_names_what_git_did() {
    let dir = git_project("silent-check-reason").await;
    std::fs::write(dir.join("package.json"), r#"{"scripts":{"test":"node -e 0"}}"#).unwrap();
    let sha = commit(&dir, "x.txt", "x\n").await;
    let names = ["test".to_string()];
    for (end, reason) in [
        (End::TimedOut, "REVIEW_GIT_SILENT"),
        (End::Stopped, "REVIEW_GIT_SILENT"),
        (End::NotStarted, "REVIEW_GIT_FAILED"),
        (End::NotFound, "REVIEW_GIT_FAILED"),
    ] {
        let silence = pretend(end, in_dir(&dir, &["status"]));
        let got = run_trusted_checks(&dir, &sha, &sha, &names, &names, |_| true, Duration::from_secs(30)).await.remove(0);
        assert!(silence.hits() > 0, "{end:?}");
        assert_eq!((got.exit_code, got.git), (None, Some(reason)), "{end:?}: {}", got.output);
        let passed = Check { exit_code: Some(0), ..Default::default() };
        let failed = Check { exit_code: Some(1), ..Default::default() };
        let ran = Check { observed_exit_code: Some(1), ..got.clone() };
        assert_eq!(kept_by_git(&[passed, got.clone()]), Some(reason));
        assert_eq!(kept_by_git(&[failed, got]), None, "the card would say that nothing is known against the work");
        assert_eq!(kept_by_git(&[ran]), None);
    }
}

/// What git was silent about once is not told of a later review of the same run, whose checks really failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_silence_of_the_last_review_is_not_kept_for_the_next() {
    let f = Fixture::new("silent-once").await;
    f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
    let store = async |patch: Value| {
        let mut run = f.run("run_plan_a").await.unwrap();
        for (key, value) in patch.as_object().unwrap() {
            run[key] = value.clone();
        }
        f.state.db.call(move |conn| runs::save_run(conn, "run_plan_a", &run)).await.unwrap()
    };
    let stored = store(json!({"noAnswer": true})).await;
    assert_eq!(stored["noAnswer"], true);
    let mut evidence = Map::new();
    super::batch_review::forget_silence(&mut evidence, &stored);
    let stored = store(Value::Object(evidence)).await;
    assert_ne!(stored["noAnswer"], true, "{stored}");
    f.finished().await;
}

/// The copy cannot be brought up to date because git is silent for all of its time: at a planning the user is told
/// what the plan was made from, at an approval nothing starts; the folder and the copy stay, and later both go well.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_git_was_silent_about_before_a_dispatch_loses_nothing() {
    let f = Fixture::new("silent-before").await;
    let folder = f.user.to_string_lossy().into_owned();
    let head = f.head().await;
    f.card("plan_a", json!({})).await;
    std::fs::write(f.user.join("别的.txt"), "用户刚改的\n").unwrap();
    for word in ["config", "status", "add", "commit"] {
        let silence = pretend(End::TimedOut, in_dir(&f.mirror, &[word]));
        // The planning is over before the click: as long as it reads the copy, an approval waits for it.
        let note = work::planning(&f.state, &folder).await.unwrap().note.expect("a plan from an old copy, without a word");
        assert!(note.contains(SILENT) && note.contains("规划时看不到"), "{word}: {note}");
        let refused = f.approve("plan_a").await.unwrap_err();
        assert!(silence.hits() > 1, "{word}");
        assert!(refused.contains(SILENT) && refused.contains("你的文件夹没有改动，请重试"), "{word}: {refused}");
        for wrong in ["删除", "重新导入", "没有找到", "不见了"] {
            assert!(!refused.contains(wrong) && !note.contains(wrong), "{word}: {refused} / {note}");
        }
        assert_nothing_started(&f, "plan_a").await;
        assert_eq!(std::fs::read_to_string(f.user.join("别的.txt")).unwrap(), "用户刚改的\n");
        drop(silence);
        assert_eq!(f.head().await, head, "{word}: a commit nobody was told of");
    }
    f.approve("plan_a").await.unwrap();
    assert_eq!(git(&f.mirror, &["show", "HEAD:别的.txt"]).await, "用户刚改的");
    f.end().await;
}

/// An undo puts the user's files back whatever git does; what the copy does not know yet is caught up on before
/// anything starts from it, and until then the user is told that git is what kept it.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_git_was_silent_about_is_done_and_the_copy_follows_before_the_next_start() {
    for word in ["status", "--index-info", "commit", "reset"] {
        let f = Fixture::new("silent-undo").await;
        let before = std::fs::read(f.user.join("说明.txt")).unwrap();
        f.delivered(|dir| std::fs::write(dir.join("说明.txt"), "成员写的\r\n").unwrap()).await;
        f.click("publish").await.unwrap();
        assert_ne!(std::fs::read(f.user.join("说明.txt")).unwrap(), before);
        f.card("plan_next", json!({})).await;
        {
            let silence = pretend(End::TimedOut, in_dir(&f.mirror, &[word]));
            let told = f.undo().await.unwrap();
            assert!(silence.hits() > 0, "{word}");
            assert_eq!(told["writeBack"]["undo"]["state"], "undone", "{word}: {told}");
            assert_eq!(std::fs::read(f.user.join("说明.txt")).unwrap(), before, "{word}: the user's file");
            assert_eq!(f.run("run_plan_a").await.unwrap()["writeBack"]["undo"]["copyBehind"], true, "{word}: not kept in mind");
            if word != "--index-info" {
                let refused = f.approve("plan_next").await.unwrap_err();
                for part in [SILENT, "还没有记进", "没有派工", "你的文件夹没有改动，请重试"] {
                    assert!(refused.contains(part), "{word}: {part}: {refused}");
                }
                assert_eq!(f.plan("plan_next").await["status"], "PENDING", "{word}");
            }
        }
        f.approve("plan_next").await.unwrap();
        let next = f.run("run_plan_next").await.unwrap();
        let member = PathBuf::from(next["candidatePath"].as_str().unwrap());
        assert_eq!(std::fs::read(member.join("说明.txt")).unwrap(), before, "{word}: a member starts from what was undone");
        assert_eq!(f.run("run_plan_a").await.unwrap()["writeBack"]["undo"].get("copyBehind"), None, "{word}");
        f.end().await;
    }
}
