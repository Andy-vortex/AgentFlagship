//! Git that does not answer is not git that says "no" (GT1): no fact is made of it, and every check that
//! needs the fact refuses. The silence is pretended (`process::pretend`), so nothing here waits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::batch_review::{Outcome, review_candidate};
use super::dispatch::{DispatchOptions, dispatch};
use super::git_run::{Base, GitError, RunIntegration, check_target, target_head, verify_landing};
use super::local_run_tests::{Fixture, git, proposal, task};
use super::plans::propose;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use super::review::{Check, ReviewInput, review_run, run_trusted_checks, trusted_commands};
use super::routing::POLICY_KEY;
use super::runs;
use crate::local::publish::{self, Landing};
use crate::local::work;
use crate::process::Spec;
use crate::process::pretend::{End, in_dir, pretend};
use crate::repo;
use crate::util::{TestDir, now_ms, test_dir};
use crate::worktree::{self, Context, Ended, WorktreeError, Worktrees};

const SILENT: &str = "git 没有及时回应";

async fn commit(dir: &Path, name: &str, text: &str) -> String {
    std::fs::write(dir.join(name), text).unwrap();
    git(dir, &["add", "--all"]).await;
    git(dir, &["commit", "-q", "-m", name]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

async fn git_project(label: &str) -> TestDir {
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
async fn on_git(label: &str) -> (Fixture, TestDir) {
    let f = Fixture::new(label).await;
    let dir = git_project(&format!("{label}-repo")).await;
    let (sid, path) = (f.session.clone(), dir.to_string_lossy().into_owned());
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, path])?)).await.unwrap();
    (f, dir)
}

/// What an approval that could not be checked tells the user: true, complete and in their words.
fn assert_told(message: &str) {
    for part in ["没有开始", "项目没有任何改动", "方案还在", "再批准一次"] {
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

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_without_an_answer_records_and_starts_nothing_and_can_be_given_again() {
    let (f, dir) = on_git("silent-approve").await;
    f.card("plan_a", json!({})).await;
    let ends = [
        (End::TimedOut, "没能在时限内核对项目的当前状态"),
        (End::Stopped, "程序正在退出"),
        (End::NotFound, "没有找到 git"),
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
    let planning = work::planning(&f.state, &f.user.to_string_lossy()).await.unwrap();
    assert_eq!(planning.note, None);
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
        ("run_detached", Value::Null, "Cannot start on a detached Git HEAD"),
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
    // The candidate of the refused run that got as far as having one.
    let list = git(&dir, &["worktree", "list", "--porcelain"]).await;
    let left: Vec<&Path> =
        list.lines().filter_map(|l| l.strip_prefix("worktree ")).map(Path::new).filter(|p| p.ends_with("checkout")).collect();
    assert_eq!(left.len(), 1, "a run without a baseline got a candidate: {list}");
    std::fs::remove_dir_all(left[0].parent().unwrap()).unwrap();
    f.end().await;
}

// ---- 2: where the stage before left the project ----

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_is_not_called_a_mismatch_when_git_is_silent() {
    let (f, dir) = on_git("silent-stage").await;
    let head = git(&dir, &["rev-parse", "HEAD"]).await;
    f.card("plan_a", json!({"previousStageSha": head})).await;
    let here = in_dir(&dir, &["rev-parse", "HEAD"]);
    let silence = pretend(End::TimedOut, move |s: &Spec| here(s) && !s.args.iter().any(|a| a == "--symbolic-full-name"));
    let refused = f.approve("plan_a").await.unwrap_err();
    assert_eq!(silence.hits(), 1);
    assert_told(&refused);
    assert!(refused.contains("没能在时限内核对"), "{refused}");
    assert_nothing_started(&f, "plan_a").await;
    drop(silence);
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
    for word in ["rev-parse", "merge-base", "rev-list"] {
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
    let silence = pretend(End::TimedOut, in_dir(&candidate, &["cat-file"]));
    let result = blocked(&mut run).await;
    assert_eq!(silence.hits(), 1, "a check ran although its command could not be read");
    assert!(result.contains(SILENT) && result.contains("没有合入") && result.contains("没能读到这个项目的检查命令"), "{result}");
    assert_eq!(run.evidence["blockReason"], "INSUFFICIENT_EVIDENCE");
    drop(silence);
    // There really is no command: that is still what the user is told.
    let result = blocked(&mut run).await;
    assert!(!result.contains(SILENT) && result.contains("候选未合入"), "{result}");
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
    for (end, ended) in [(End::TimedOut, Ended::TimedOut), (End::NotFound, Ended::Missing), (End::NotStarted, Ended::Broken)] {
        let _silence = pretend(end, in_dir(&dir, &["cat-file"]));
        assert_eq!(trusted_commands(&dir, &with, &names).await.unwrap_err(), ended);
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
        [&["--get", "core.eol"][..], &["--show-toplevel"], &[base.as_str()], &["cat-file"], &["HEAD^{commit}"], &["status"], &["ls-files"]];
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
    let silent = GitError::NoAnswer(Ended::TimedOut);
    {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &["symbolic-ref"]));
        assert_eq!(RunIntegration::open(&dir, "run_a").await.err(), Some(silent.clone()), "not a detached HEAD");
    }
    let run = RunIntegration::open(&dir, "run_a").await.unwrap();
    let base = Base {
        workspace: run.workspace.to_string_lossy().into_owned(),
        repository: run.repository.clone(),
        original_branch: run.original_branch.clone(),
        original_sha: first.clone(),
    };
    for word in ["status", "symbolic-ref", "worktree"] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &[word]));
        assert_eq!(check_target(&base).await, Err(silent.clone()), "{word}");
    }
    let commits = format!("{first}^{{commit}}");
    for words in [&[commits.as_str()][..], &["merge-base"], &["status"]] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, words));
        let told = verify_landing(&base, &first).await.unwrap_err().to_string();
        assert!(told.contains(SILENT) && told.contains("请再试一次") && !told.contains("不匹配"), "{words:?}: {told}");
    }
    assert_eq!(verify_landing(&base, &first).await.unwrap_err().to_string(), "目标仍在基线，请先手动快进到候选提交。");
    let _silence = pretend(End::TimedOut, in_dir(&run.execution_path, &["merge-base"]));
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
    for word in ["diff", "ls-tree"] {
        let _silence = pretend(End::TimedOut, in_dir(&dir, &[word]));
        let got = super::readback::verify_staged(&dir, &first, &second, &blobs).await;
        assert_eq!(got, Err(GitError::NoAnswer(Ended::TimedOut)), "{word}");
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
    for words in [&["--is-inside-work-tree"][..], &["--verify", "HEAD"], &["--git-common-dir"]] {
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
    assert_eq!((made.ok, made.unanswered(), silence.hits()), (false, Some(Ended::TimedOut), 1));
    drop(silence);
    assert_eq!(git(&dir, &["branch", "--list", "other"]).await, "");
    // The real "no" is still one.
    let plain = test_dir("silent-tree-plain");
    assert_eq!(trees.prepare(&db, &plain, "s1", "t2", Some(&head)).await, Err(WorktreeError::NotGit));
    assert_eq!(trees.prepare(&db, &plain, "s1", "t2", None).await.unwrap().execution_path, plain.to_path_buf());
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
    let silence = pretend(End::TimedOut, in_dir(&f.mirror, &["symbolic-ref"]));
    let Landing::Waiting(record) = publish::land(&f.state, &integration, &stored, false, || false).await else { panic!("written") };
    assert!(silence.hits() > 0);
    let told = record["message"].as_str().unwrap();
    assert!(told.contains(SILENT) && told.contains("你的文件夹保持原样") && !told.contains("不一样了"), "{told}");
    drop(silence);
    assert_eq!(std::fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");
    git(&f.mirror, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "x"]).await;
    let Landing::Waiting(record) = publish::land(&f.state, &integration, &stored, false, || false).await else { panic!("written") };
    assert!(record["message"].as_str().unwrap().contains("程序里保存的那一份和派工时不一样了"), "{record}");
    drop(integration);
    f.finished().await;
}
