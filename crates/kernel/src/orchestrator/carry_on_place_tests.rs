//! Where the things are that a "go on" was paid for. However it ends, they are in the candidate, or the user is told
//! where they are, why they are not in it, and what can be done.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::super::recovery_matrix_tests::{Fixture, RUN_ID, git};
use super::super::control;
use super::end_tests::{is_back, merges, until};
use super::tests::{click, ended, has, started, waiting};
use super::*;
use crate::server::Shared;

const NEW: &str = "api verified\r\n";

fn rules(f: &Fixture, api: Value, docs: Value) {
    let member = |id: &str, more: Value| {
        let mut rule = json!({"match": format!("[执行单] {id} "), "lines": ["已写入。"]});
        rule.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        rule
    };
    let all = json!({"review": {"verdict": "PASS"}, "workers": [member("api", api), member("docs", docs)]});
    std::fs::write(f.root.join("script.json"), all.to_string()).unwrap();
}

fn hook(f: &Fixture, body: &str) {
    let hooks = f.workspace.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let file = hooks.join("pre-commit");
    std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn branches(f: &Fixture) -> Vec<String> {
    let all = git(&f.workspace, &["for-each-ref", "--format=%(refname:short)", "refs/heads/agentoffice/run-*"]);
    all.lines().map(str::to_string).collect()
}

fn remove(f: &Fixture, run: &Value) {
    git(&f.workspace, &["worktree", "remove", "--force", s(run, "candidatePath")]);
    git(&f.workspace, &["branch", "-D", s(run, "candidateBranch")]);
}

/// Until the end of the run has put everything in order.
async fn wrapped_up(state: &Shared) {
    if let Some((run, _)) = state.orchestrator.registry().run(RUN_ID) {
        drop(run.lock().await);
    }
}

/// The folder of the last attempt at `task`, that of a go that came to nothing included.
fn folder(run: &Value, task: &str) -> PathBuf {
    let of_go = |a: &&Value| a["taskId"] == task && a[ASIDE] == true;
    let all = arr(&run["attempts"]);
    let one = all.iter().rfind(of_go).or_else(|| last(all, task)).unwrap();
    PathBuf::from(one["path"].as_str().unwrap())
}

fn read(folder: &Path, file: &str) -> String {
    std::fs::read_to_string(folder.join(file)).unwrap_or_else(|e| panic!("{}: {e}", folder.display()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Refusal {
    Hook,
    HookThatRewrites,
    BranchGone,
    BranchMoved,
}

/// M1: the member did its work and was paid for it, and the candidate could not take it.
#[tokio::test(flavor = "multi_thread")]
async fn work_that_could_not_be_taken_in_is_named_with_its_folder_and_why() {
    for refusal in [Refusal::Hook, Refusal::HookThatRewrites, Refusal::BranchGone, Refusal::BranchMoved] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"write": {"api.txt": NEW}, "waitForFile": "go"}), json!({}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("api did not start", async || started(&f, "api") == 1).await;
        let at_work = f.snapshot().await;
        let (why, holds) = match refusal {
            Refusal::Hook => {
                hook(&f, "echo \"lint says no\" >&2\nexit 1");
                ("lint says no", NEW)
            }
            Refusal::HookThatRewrites => {
                hook(&f, "printf 'formatted\\n' > api.txt\ngit add api.txt");
                ("提交检查改动了文件", "formatted\n")
            }
            Refusal::BranchGone => {
                remove(&f, &at_work);
                ("对不上了", NEW)
            }
            Refusal::BranchMoved => {
                git(Path::new(s(&at_work, "candidatePath")), &["commit", "--allow-empty", "-m", "of somebody else"]);
                ("对不上了", NEW)
            }
        };
        std::fs::write(f.root.join("go"), "").unwrap();
        let run = ended(&f, "REVIEWED").await;
        wrapped_up(&state).await;
        let at = folder(&run, "api");
        assert_eq!(read(&at, "api.txt"), holds, "{refusal:?}");
        let (_, seen) = is_back(&f, &state, &before, 1).await;
        for told in [s(&run, "summary"), s(&seen, "reason")] {
            assert!(told.contains(&format!("工作树 `{}`", at.display())), "{refusal:?}: {told}");
            assert!(told.contains("做完了，但没能收进候选") && told.contains(why), "{refusal:?}: {told}");
            assert!(!told.contains(s(&at_work, "candidateBranch")), "{refusal:?}: nothing of it is there: {told}");
        }
        assert!(!s(&run, "summary").contains("没有交回"), "{refusal:?}: {}", run["summary"]);
        assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 1), "{refusal:?}");
        merges(&mut f, &state, &seen, &before).await;
    }
}

/// What was taken in before is on a branch that somebody removed since: it still has its commit.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_on_a_branch_that_is_gone_is_named_by_its_commit() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({"write": {"docs.txt": "docs again\n"}, "waitForFile": "go"}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("docs did not start", async || started(&f, "docs") == 2).await;
    let at_work = f.snapshot().await;
    remove(&f, &at_work);
    std::fs::write(f.root.join("go"), "").unwrap();
    let run = ended(&f, "REVIEWED").await;
    let sha = s(&at_work, "candidateSha");
    assert_ne!(at_work["candidateSha"], before["candidateSha"]);
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{sha}:api.txt")]), "14", "with its line end");
    assert_eq!(read(&folder(&run, "docs"), "docs.txt"), "docs again\n");
    let (_, seen) = is_back(&f, &state, &before, 1).await;
    for told in [s(&run, "summary"), s(&seen, "reason")] {
        assert!(told.contains(&format!("提交 `{sha}`")) && told.contains("已经不在了"), "{told}");
        assert!(told.contains(&format!("工作树 `{}`", folder(&run, "docs").display())), "{told}");
    }
    merges(&mut f, &state, &seen, &before).await;
}

/// The user removed the delivery that waited, and then the go came to nothing: nobody is told that it is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_that_is_gone_is_not_said_to_be_there() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": "half of it"}, "exit": 1, "waitForFile": "go"}), json!({}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("api did not start", async || started(&f, "api") == 1).await;
    remove(&f, &before);
    std::fs::write(f.root.join("go"), "").unwrap();
    let run = ended(&f, "REVIEWED").await;
    let told = s(&run, "summary");
    assert!(!told.contains("原样还在") && !told.contains("点“续做”"), "{told}");
    assert!(told.contains("对不上了") && told.contains(s(&before, "candidateBranch")), "{told}");
    assert!(told.contains(&format!("工作树 `{}`", folder(&run, "api").display())), "{told}");
    assert!(!has(&f.preview(&state).await, "publish"));
    f.shutdown_current().await;
}

/// The one end that takes the place of what was there: the new one holds it, and nothing else is left.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_taken_in_is_the_candidate_and_the_one_before_is_gone() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    wrapped_up(&state).await;
    assert_eq!(branches(&f), [s(&run, "candidateBranch")], "only the new one");
    assert_ne!(run["candidateBranch"], before["candidateBranch"]);
    assert!(!Path::new(s(&before, "candidatePath")).exists());
    let (old, new) = (s(&before, "candidateSha"), s(&run, "candidateSha"));
    git(&f.workspace, &["merge-base", "--is-ancestor", old, new]);
    assert!(s(&run, "summary").contains(s(&run, "candidateBranch")) && !s(&run, "summary").contains("没做成"), "{}", run["summary"]);
    let seen = f.preview(&state).await;
    click(&f, &state, &seen, "publish").await.unwrap();
    assert_eq!(std::fs::read_to_string(f.workspace.join("api.txt")).unwrap(), NEW);
    f.shutdown_current().await;
}

/// What a run says after the user's stop: where the one before is, and where what the go made is.
fn names_both(f: &Fixture, told: &str, before: &Value, new: &str, half: &Path) {
    let (old, sha) = (s(before, "candidateBranch"), s(before, "candidateSha"));
    assert_eq!(git(&f.workspace, &["rev-parse", &format!("refs/heads/{old}")]), sha, "it stays");
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{new}:api.txt")]), "14", "with its line end");
    assert_eq!(read(half, "docs.txt"), "half of it");
    for name in [format!("分支 `{old}`"), format!("分支 `{new}`"), format!("工作树 `{}`", half.display())] {
        assert!(told.contains(&name), "{name} is not in: {told}");
    }
    assert!(told.contains("原来那份") && !told.contains("点“续做”"), "{told}");
}

/// M2: one task was delivered and one is at work when the user stops it, all of it or that task.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_stop_both_are_there_and_named() {
    for whole in [true, false] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"write": {"api.txt": NEW}}), json!({"write": {"docs.txt": "half of it"}, "hang": true}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("docs is not at work", async || f.stub_calls().iter().any(|c| c["event"] == "hang")).await;
        let at_work = f.snapshot().await;
        stop(&f, &state, whole, "docs").await;
        wrapped_up(&state).await;
        let run = f.snapshot().await;
        assert!(!open(&run) && run["phase"] != "REVIEWED", "{whole}: {run}");
        names_both(&f, s(&run, "summary"), &before, s(&at_work, "candidateBranch"), &folder(&run, "docs"));
        assert_eq!(s(&run, "summary").matches(s(&at_work, "candidateBranch")).count(), 1, "said once: {}", run["summary"]);
        assert_eq!((f.head(), started(&f, "docs")), (f.baseline.clone(), 2), "{whole}");
        f.shutdown_current().await;
    }
}

async fn stop(f: &Fixture, state: &Shared, whole: bool, task: &str) {
    if whole {
        control::stop_session(state, &f.session_id).await.unwrap();
    } else {
        let thread = s(&f.snapshot().await["taskThreads"], task).to_string();
        control::intervene(state, &thread, "abort", None).await.unwrap();
    }
    until("it is still at work", async || {
        let run = f.snapshot().await;
        run["settled"] == true && !["PREPARING", "RUNNING", "REVIEWING"].contains(&s(&run, "phase"))
    })
    .await;
}

/// Stopped before its member had written anything: there is one delivery, and one place is named.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_anything_new_leaves_only_what_was_there() {
    for whole in [true, false] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"hang": true}), json!({}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("api is not at work", async || f.stub_calls().iter().any(|c| c["event"] == "hang")).await;
        stop(&f, &state, whole, "api").await;
        wrapped_up(&state).await;
        let (run, old) = (f.snapshot().await, s(&before, "candidateBranch"));
        assert_eq!(branches(&f), [old], "{whole}: no empty one is left");
        assert_eq!((&run["candidateBranch"], &run["candidateSha"]), (&before["candidateBranch"], &before["candidateSha"]));
        let told = s(&run, "summary");
        assert!(told.contains(&format!("分支 `{old}`")) && told.contains("没有做出新的") && !told.contains("工作树 `"), "{whole}: {told}");
        assert!(!folder(&run, "api").exists(), "{whole}: an empty folder is not kept");
        f.shutdown_current().await;
    }
}

/// The user's stop was stored, and the kernel was gone before the run had ended: it is not offered again as if nobody had
/// stopped it, and both are named as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_that_was_stopped_is_not_put_back_by_a_restart() {
    for (key, value) in [("cancelled", json!(true)), ("endedTasks", json!(["docs"]))] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"write": {"api.txt": NEW}}), json!({"write": {"docs.txt": "half of it"}, "hang": true}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("docs is not at work", async || f.stub_calls().iter().any(|c| c["event"] == "hang")).await;
        f.shutdown_current().await;
        let mut run = f.snapshot().await;
        assert!(run[CONTINUED].is_object(), "in the middle of it: {run}");
        run[key] = value;
        f.save_snapshot(&run).await;
        let state = f.restart().await;
        let now = f.snapshot().await;
        assert!(now["phase"] == "INTERRUPTED" && !open(&now), "{key}: {now}");
        names_both(&f, s(&now, "summary"), &before, s(&run, "candidateBranch"), &folder(&now, "docs"));
        let mut again = seen.clone();
        again["revision"] = now["revision"].clone();
        again["expectedSha"] = now["candidateSha"].clone();
        for action in ["publish", "resume"] {
            assert!(click(&f, &state, &again, action).await.is_err(), "{key}: {action}");
        }
        assert_eq!((f.head(), started(&f, "api"), started(&f, "docs")), (f.baseline.clone(), 1, 2), "{key}");
        f.shutdown_current().await;
    }
}

#[test]
fn what_was_made_is_sorted_by_whether_it_was_taken_in() {
    let here = std::env::temp_dir().to_string_lossy().into_owned();
    let made = |a: Value| made(&[a], None, None);
    let one = |receipt: Value, after: Value| json!({"path": here, "receipt": receipt, "after": after, "refused": "why"});
    assert_eq!(made(one(json!("PASSED"), json!("sha"))), Value::Null, "it is on the branch");
    assert_eq!(made(one(json!("PASSED"), Value::Null))["refused"], json!([{"path": here, "why": "why"}]));
    assert_eq!(made(one(json!("FAILED"), Value::Null))["paths"], json!([here]));
    assert_eq!(made(one(Value::Null, Value::Null))["paths"], json!([here]), "the kernel was gone");
    assert_eq!(made(json!({"path": format!("{here}/no-such-folder"), "receipt": "PASSED"})), Value::Null, "nothing is there");
}

/// On a local folder the branches are in the copy that the software keeps: it is named with them.
#[test]
fn after_a_stop_the_copy_of_a_local_folder_is_named() {
    let mut run = super::tests::stored();
    run["targetKind"] = json!(LOCAL_FOLDER);
    (run["workspace"], run["candidateBranch"]) = (json!("the-copy"), json!("of-before"));
    claim(&mut run, Value::Null);
    assert_eq!(after_stop(&run), None, "nobody stopped it");
    run["phase"] = json!("RUNNING");
    run["cancelled"] = json!(true);
    let told = after_stop(&run).unwrap();
    assert!(
        told.contains("内部副本 `the-copy` 的分支 `of-before`") && told.contains("没有做出新的") && told.contains("没有写回"),
        "{told}"
    );
    (run["candidateBranch"], run["candidateSha"]) = (json!("of-the-go"), json!("d"));
    let new = json!({"id": "4", "taskId": "a", "receipt": "PASSED", "before": "c", "after": "d"});
    run["attempts"].as_array_mut().unwrap().push(new);
    let told = after_stop(&run).unwrap();
    for name in ["of-before", "of-the-go"] {
        assert!(told.contains(&format!("内部副本 `the-copy` 的分支 `{name}`")), "{told}");
    }
}
