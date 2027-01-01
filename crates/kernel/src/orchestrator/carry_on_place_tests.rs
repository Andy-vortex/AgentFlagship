//! Where the things are that a "go on" was paid for. However it ends, they are in the candidate, or the user is told
//! where they are, why they are not in it, and what can be done. The ways it can end, and the test of each:
//!
//! | How it ends                              | Test                                                             |
//! |------------------------------------------|------------------------------------------------------------------|
//! | Taken in                                 | `what_was_taken_in_is_the_candidate_and_the_one_before_is_gone`  |
//! | A commit hook refused it                 | `work_that_could_not_be_taken_in_is_named_with_its_folder_and_why` |
//! | A hook changed it, so it is not what was read back | the same                                               |
//! | The branch of the go was removed         | the same, and `what_was_on_a_branch_that_is_gone_is_named_by_its_commit` |
//! | The branch of the go was changed         | the same                                                         |
//! | Another limit                            | `flow-unfinished.test.ts`, "a go that is cut short once more …" |
//! | A member broke off, the review sent it back | `what_a_go_made_is_still_there_where_the_user_is_told`        |
//! | The user stopped it, or one of its tasks | `after_a_stop_both_are_there_and_named`                          |
//! | Stopped when the work had just been read | `a_stop_that_comes_as_the_work_is_handed_in_leaves_what_was_written` |
//! | Git did not answer                       | `work_that_git_did_not_answer_about_is_named_and_nothing_is_called_changed` |
//! | The kernel was gone                      | `a_restart_after_a_new_delivery_…`, `gone_before_anybody_was_asked_…` |
//! | Stopped, and then the kernel was gone    | `a_go_that_was_stopped_is_not_put_back_by_a_restart`             |

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::ask_again_tests::{limits_off, narrowed};
use super::super::recovery_matrix_tests::{Fixture, Point, RUN_ID, git};
use super::super::wrap_up::{At, Pause};
use super::super::{control, recovery_ops, store};
use super::end_tests::{is_back, merges, until};
use super::tests::{WHY, click, ended, has, request, script, started, waiting};
use super::*;
use crate::process::pretend::{End, in_dir, pretend};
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

/// The branch of the go is there, but somebody moved it to where the commit of the go is not: it is not named as being on it.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_on_a_branch_that_was_moved_away_is_named_by_its_commit() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({"write": {"docs.txt": "docs again\n"}, "waitForFile": "go"}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("docs did not start", async || started(&f, "docs") == 2).await;
    let at_work = f.snapshot().await;
    let (branch, sha) = (s(&at_work, "candidateBranch"), s(&at_work, "candidateSha"));
    git(&f.workspace, &["update-ref", &format!("refs/heads/{branch}"), s(&before, "candidateSha")]);
    std::fs::write(f.root.join("go"), "").unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{sha}:api.txt")]), "14", "with its line end");
    let (_, seen) = is_back(&f, &state, &before, 1).await;
    for told in [s(&run, "summary"), s(&seen, "reason")] {
        assert!(told.contains(&format!("提交 `{sha}`（它的分支 `{branch}` 已经不在了，或者被改过）")), "{told}");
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
        assert!(run[CONTINUED].is_null(), "{whole}: the go is over: {run}");
        names_both(&f, s(&run, "summary"), &before, s(&at_work, "candidateBranch"), &folder(&run, "docs"));
        assert_eq!(s(&run, "summary").matches(s(&at_work, "candidateBranch")).count(), 1, "said once: {}", run["summary"]);
        assert_eq!((f.head(), started(&f, "docs")), (f.baseline.clone(), 2), "{whole}");
        f.shutdown_current().await;
    }
}

/// Somebody removed the branches of both before the stop: each is named by its commit, and neither as untouched.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_stop_what_is_gone_is_named_by_its_commit() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({"write": {"docs.txt": "half of it"}, "hang": true}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("docs is not at work", async || f.stub_calls().iter().any(|c| c["event"] == "hang")).await;
    let at_work = f.snapshot().await;
    remove(&f, &at_work);
    remove(&f, &before);
    stop(&f, &state, true, "docs").await;
    wrapped_up(&state).await;
    let run = f.snapshot().await;
    let told = s(&run, "summary");
    for gone in [&before, &at_work] {
        let (branch, sha) = (s(gone, "candidateBranch"), s(gone, "candidateSha"));
        assert!(told.contains(&format!("提交 `{sha}`（它的分支 `{branch}` 已经不在了，或者被改过）")), "{told}");
    }
    assert!(!told.contains("没有动"), "{told}");
    assert!(told.contains(&format!("工作树 `{}`", folder(&run, "docs").display())), "{told}");
    f.shutdown_current().await;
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrote {
    Files,
    /// And committed them itself: its folder looks clean.
    ACommit,
    Nothing,
}

/// The member is done and its work was read when the stop comes: it does not count any more, and what it wrote stays. One
/// that wrote nothing leaves no folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_comes_as_the_work_is_handed_in_leaves_what_was_written() {
    use Wrote::*;
    for (whole, wrote) in [(true, Files), (false, Files), (true, ACommit), (false, ACommit), (true, Nothing), (false, Nothing)] {
        let writes = wrote != Nothing;
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, if writes { json!({"write": {"api.txt": NEW}}) } else { json!({}) }, json!({}));
        let pause = paused(&state, At::HandedIn);
        click(&f, &state, &seen, "resume").await.unwrap();
        tokio::time::timeout(Duration::from_secs(60), pause.reached.notified()).await.expect("the member handed nothing in");
        let (run, ctl) = state.orchestrator.registry().run(RUN_ID).unwrap();
        drop(run);
        let (st, session) = (state.clone(), f.session_id.clone());
        let now = f.snapshot().await;
        let thread = s(&now["taskThreads"], "api").to_string();
        let rt = state.orchestrator.registry().runtime(&thread).unwrap();
        if wrote == ACommit {
            let its = PathBuf::from(s(last(arr(&now["attempts"]), "api").unwrap(), "path"));
            git(&its, &["add", "-A"]);
            git(&its, &["commit", "-m", "by the member itself"]);
            assert_eq!(git(&its, &["status", "--porcelain"]), "", "nothing is open in it");
        }
        let stopping = tokio::spawn(async move {
            if whole {
                control::stop_session(&st, &session).await.map(|_| ()).map_err(|e| e.message)
            } else {
                control::intervene(&st, &thread, "abort", None).await.map(|_| ()).map_err(|e| e.message)
            }
        });
        until("the stop did not arrive", async || {
            (ctl.stops.stopped() || !ctl.stops.ended_tasks().is_empty()) && rt.aborted_by_user.load(std::sync::atomic::Ordering::SeqCst)
        })
        .await;
        pause.go.notify_one();
        stopping.await.unwrap().unwrap();
        until("it is still at work", async || f.snapshot().await["settled"] == true).await;
        wrapped_up(&state).await;
        let run = f.snapshot().await;
        assert!(!open(&run) && run["phase"] != "REVIEWED", "{whole} {wrote:?}: {run}");
        let (at, told) = (folder(&run, "api"), s(&run, "summary"));
        assert_eq!(at.exists(), writes, "{whole} {wrote:?}: {told}");
        let (old_branch, old_sha) = (s(&before, "candidateBranch"), s(&before, "candidateSha"));
        assert_eq!(git(&f.workspace, &["rev-parse", &format!("refs/heads/{old_branch}")]), old_sha, "{whole} {wrote:?}");
        assert_eq!(branches(&f), [old_branch], "{whole} {wrote:?}: no empty fork branch is left");
        assert!(told.contains(&format!("分支 `{old_branch}`")) && told.contains("都没有合入"), "{whole} {wrote:?}: {told}");
        assert_eq!(told.contains(&format!("工作树 `{}`", at.display())), writes, "{whole} {wrote:?}: {told}");
        if writes {
            assert_eq!(read(&at, "api.txt"), NEW, "{whole} {wrote:?}");
        } else {
            assert!(told.contains("没有做出新的"), "{whole} {wrote:?}: {told}");
        }
        assert_eq!((f.head(), started(&f, "docs")), (f.baseline.clone(), 1), "{whole} {wrote:?}");
        f.shutdown_current().await;
    }
}

/// The member settled its delivery (`rt.settle()` won) just before the stop arrived:
/// - a whole-session stop (`stop_session`) lets the already-settled delivery land on the go's own
///   candidate branch, cleans up the worker folder, keeps both branches without merging, and names
///   them truthfully (or leaves only the old branch when nothing new was written);
/// - a single-task abort (`intervene("abort")`) is refused once the worker has settled, and the go
///   continues cleanly.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_comes_just_after_the_work_is_settled_keeps_it_on_its_branch() {
    use Wrote::*;
    for wrote in [Files, ACommit, Nothing] {
        let writes = wrote != Nothing;
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, if writes { json!({"write": {"api.txt": NEW}}) } else { json!({}) }, json!({}));
        let pause = paused(&state, At::Settled);
        click(&f, &state, &seen, "resume").await.unwrap();
        tokio::time::timeout(Duration::from_secs(60), pause.reached.notified()).await.expect("the member did not settle");
        let (run, ctl) = state.orchestrator.registry().run(RUN_ID).unwrap();
        drop(run);
        let now = f.snapshot().await;
        let thread = s(&now["taskThreads"], "api").to_string();
        let rt = state.orchestrator.registry().runtime(&thread).unwrap();
        if wrote == ACommit {
            let its = PathBuf::from(s(last(arr(&now["attempts"]), "api").unwrap(), "path"));
            git(&its, &["add", "-A"]);
            git(&its, &["commit", "-m", "by the member itself"]);
            assert_eq!(git(&its, &["status", "--porcelain"]), "", "nothing is open in it");
        }
        let (st, session) = (state.clone(), f.session_id.clone());
        let stopping = tokio::spawn(async move { control::stop_session(&st, &session).await.map(|_| ()).map_err(|e| e.message) });
        until("the stop did not arrive", async || ctl.stops.stopped() && rt.aborted_by_user.load(std::sync::atomic::Ordering::SeqCst))
            .await;
        pause.go.notify_one();
        stopping.await.unwrap().unwrap();
        until("it is still at work", async || f.snapshot().await["settled"] == true).await;
        wrapped_up(&state).await;
        let run = f.snapshot().await;
        assert!(!open(&run) && run["phase"] != "REVIEWED", "{wrote:?}: {run}");
        let (at, told) = (folder(&run, "api"), s(&run, "summary"));
        assert!(!at.exists(), "{wrote:?}: worker folder should be cleaned up once staged: {told}");
        assert!(!told.contains(&format!("工作树 `{}`", at.display())), "{wrote:?}: {told}");
        let (old_branch, old_sha) = (s(&before, "candidateBranch"), s(&before, "candidateSha"));
        assert_eq!(git(&f.workspace, &["rev-parse", &format!("refs/heads/{old_branch}")]), old_sha, "{wrote:?}");
        assert!(told.contains(&format!("分支 `{old_branch}`")) && told.contains("都没有合入"), "{wrote:?}: {told}");
        if writes {
            let new_branch = s(&run, "candidateBranch");
            assert_ne!(new_branch, old_branch, "{wrote:?}");
            assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{new_branch}:api.txt")]), "14", "{wrote:?}: with its line end");
            assert!(told.contains(&format!("分支 `{new_branch}`")), "{wrote:?}: {told}");
        } else {
            assert_eq!(branches(&f), [old_branch], "{wrote:?}: no empty fork branch is left");
            assert!(told.contains("没有做出新的"), "{wrote:?}: {told}");
        }
        assert_eq!((f.head(), started(&f, "docs")), (f.baseline.clone(), 1), "{wrote:?}");
        f.shutdown_current().await;
    }

    // Single-task abort after `rt.settle()` is refused with TASK_NOT_STOPPABLE, and the go completes.
    let (mut f, state, _before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({}));
    let pause = paused(&state, At::Settled);
    click(&f, &state, &seen, "resume").await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), pause.reached.notified()).await.expect("the member did not settle");
    let now = f.snapshot().await;
    let thread = s(&now["taskThreads"], "api").to_string();
    let err = control::intervene(&state, &thread, "abort", None).await.unwrap_err();
    assert_eq!(err.code, Some("TASK_NOT_STOPPABLE"), "{err:?}");
    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = None;
    pause.go.notify_one();
    let run = ended(&f, "REVIEWED").await;
    wrapped_up(&state).await;
    assert_eq!(git(&f.workspace, &["cat-file", "-s", &format!("{}:api.txt", s(&run, "candidateBranch"))]), "14");
    assert_eq!(started(&f, "docs"), 2);
    f.shutdown_current().await;
}

/// Git gives no answer when the work is to be taken in, or when the delivery that waits is looked at: neither the work nor
/// the delivery nor the candidate is said to have changed, and none is said to be as it was.
#[tokio::test(flavor = "multi_thread")]
async fn work_that_git_did_not_answer_about_is_named_and_nothing_is_called_changed() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}, "waitForFile": "go"}), json!({}));
    click(&f, &state, &seen, "resume").await.unwrap();
    until("api did not start", async || started(&f, "api") == 1).await;
    let at_work = f.snapshot().await;
    let own = pretend(End::TimedOut, in_dir(Path::new(s(&at_work, "candidatePath")), &[]));
    let old = pretend(End::TimedOut, in_dir(Path::new(s(&before, "candidatePath")), &[]));
    std::fs::write(f.root.join("go"), "").unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert!(own.hits() > 0 && old.hits() > 0);
    let (at, told) = (folder(&run, "api"), s(&run, "summary"));
    assert_eq!(read(&at, "api.txt"), NEW);
    assert!(told.contains(&format!("工作树 `{}`", at.display())) && told.contains("git 没有及时回应"), "{told}");
    assert!(told.contains("现场需核对") && told.contains("不是交付本身的问题"), "{told}");
    for no in ["对不上", "删掉", "改过", "原样还在", "点“续做”"] {
        assert!(!told.contains(no), "{no}: {told}");
    }
    drop((own, old));
    wrapped_up(&state).await;
    let (_, seen) = is_back(&f, &state, &before, 1).await;
    merges(&mut f, &state, &seen, &before).await;
}

/// The kernel was gone during a go, and what waited was removed, changed or replaced: nobody has looked yet when the user
/// reads the message, so it says that, and the recovery list says the same.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_restart_nobody_says_the_delivery_is_there_before_looking() {
    for touched in ["branch gone", "branch moved", "folder replaced", "folder gone", "nothing"] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"write": {"api.txt": "half of it"}, "hang": true}), json!({}));
        click(&f, &state, &seen, "resume").await.unwrap();
        until("api is not at work", async || f.stub_calls().iter().any(|c| c["event"] == "hang")).await;
        f.shutdown_current().await;
        let (tree, branch) = (PathBuf::from(s(&before, "candidatePath")), s(&before, "candidateBranch"));
        match touched {
            "branch gone" => drop(git(&f.workspace, &["update-ref", "-d", &format!("refs/heads/{branch}")])),
            "branch moved" => drop(git(&tree, &["commit", "--allow-empty", "-m", "of somebody else"])),
            "folder gone" => std::fs::remove_dir_all(&tree).unwrap(),
            "folder replaced" => {
                std::fs::remove_dir_all(&tree).unwrap();
                std::fs::create_dir(&tree).unwrap();
            }
            _ => {}
        }
        let state = f.restart().await;
        let run = f.snapshot().await;
        let told = s(&run, "summary");
        assert_eq!(run["phase"], "REVIEWED", "{touched}: {told}");
        assert!(told.contains("因重启而中断") && told.contains("现场需核对"), "{touched}: {told}");
        assert!(!told.contains("原样还在") && !told.contains("可以再决定") && !told.contains("点“续做”"), "{touched}: {told}");
        assert!(told.contains("还没有核对过") != (touched == "folder gone"), "{touched}: {told}");
        assert!(told.contains(&format!("工作树 `{}`", folder(&run, "api").display())), "{touched}: {told}");
        let seen = f.preview(&state).await;
        if touched == "nothing" {
            let (_, seen) = is_back(&f, &state, &before, 1).await;
            merges(&mut f, &state, &seen, &before).await;
            continue;
        }
        assert_eq!(seen["actions"], json!(["end"]), "{touched}: {seen}");
        assert!(s(&seen, "reason").contains("现场需核对"), "{touched}: {seen}");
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
        assert!(s(&now, "summary").contains("还没有核对过") && !s(&now, "summary").contains("没有动"), "{key}: {}", now["summary"]);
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

fn paused(state: &Shared, at: At) -> Arc<Pause> {
    let pause = Arc::new(Pause { at, reached: Default::default(), go: Default::default() });
    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(pause.clone());
    pause
}

/// The click is stored, and the kernel is gone before anybody was asked: no try is used, nobody is asked by the start,
/// and the next click asks once.
#[tokio::test(flavor = "multi_thread")]
async fn gone_before_anybody_was_asked_it_is_as_if_nobody_had_clicked() {
    for at in [At::Claimed, At::Forked, At::Begun] {
        let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
        let seen = f.preview(&state).await;
        rules(&f, json!({"write": {"api.txt": NEW}}), json!({}));
        let pause = paused(&state, at);
        let (st, session, asked) = (state.clone(), f.session_id.clone(), request(&seen, "resume"));
        let going = tokio::spawn(async move { recovery_ops::confirm(&st, &session, RUN_ID, &asked).await.map_err(|e| e.message) });
        tokio::time::timeout(Duration::from_secs(60), pause.reached.notified()).await.expect("the click did not come that far");
        let stored = f.snapshot().await;
        assert!(stored[CONTINUED].is_object() && ["PREPARING", "RUNNING"].contains(&s(&stored, "phase")), "{at:?}: {stored}");
        going.abort();
        let _ = going.await;
        drop(state);
        let state = f.restart().await;
        super::super::dispatch::schedule(&state);
        let (run, seen) = is_back(&f, &state, &before, 2).await;
        assert!(s(&run, "summary").contains("因重启而中断") && !s(&run, "summary").contains("留下的改动"), "{at:?}: {}", run["summary"]);
        assert_eq!((started(&f, "api"), started(&f, "docs")), (0, 1), "{at:?}");
        click(&f, &state, &seen, "resume").await.unwrap();
        ended(&f, "REVIEWED").await;
        assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 2), "{at:?}");
        let seen = f.preview(&state).await;
        click(&f, &state, &seen, "publish").await.unwrap();
        assert_eq!(std::fs::read_to_string(f.workspace.join("api.txt")).unwrap(), NEW, "{at:?}");
        f.shutdown_current().await;
    }
}

/// The candidate of the go is made before the run is registered, and it is there that the supervisor is asked about. Refused,
/// the run is what it was, and the candidate that was made for it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_go_the_supervisor_could_not_review_leaves_no_candidate_and_what_waits_as_it_was() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({}));
    let (was, trees) = (branches(&f), git(&f.workspace, &["worktree", "list", "--porcelain"]));
    super::super::mention::test_hook::arm(&format!("dispatch_registers:{}", f.session_id), |state: Shared| async move {
        let change = state.db.call(|conn| {
            narrowed(conn);
            Ok(())
        });
        change.await.unwrap();
    });
    let refused = click(&f, &state, &seen, "resume").await.unwrap_err().message;
    assert!(refused.contains("没有派工：这一轮做完要由主控复核"), "{refused}");
    assert_eq!((branches(&f), git(&f.workspace, &["worktree", "list", "--porcelain"])), (was, trees));
    let mend = state.db.call(|conn| {
        limits_off(conn);
        Ok(())
    });
    mend.await.unwrap();
    let (run, seen) = is_back(&f, &state, &before, 2).await;
    assert!(!s(&run, "summary").contains("。。"), "{}", run["summary"]);
    assert_eq!((started(&f, "api"), started(&f, "docs")), (0, 1));
    click(&f, &state, &seen, "resume").await.unwrap();
    ended(&f, "REVIEWED").await;
    assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 2));
    f.shutdown_current().await;
}

/// A click that is refused where it is stored leaves no trace: the same request, sent again, is not taken for done.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_that_is_refused_is_not_stored() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    let folder = f.workspace.to_string_lossy().into_owned();
    // In the same step the session becomes another than the one that was approved.
    let breaks = "CREATE TRIGGER breaks AFTER INSERT ON app_settings WHEN NEW.key GLOB 'recovery_claim:*'
                  BEGIN UPDATE sessions SET workspace_path = 'elsewhere'; END";
    state.db.call(move |conn| Ok(conn.execute_batch(breaks)?)).await.unwrap();
    assert!(click(&f, &state, &seen, "resume").await.is_err());
    let mend = move |conn: &mut rusqlite::Connection| {
        conn.execute_batch("DROP TRIGGER breaks")?;
        Ok(conn.execute("UPDATE sessions SET workspace_path = ?", [folder])?)
    };
    state.db.call(mend).await.unwrap();
    assert_eq!(f.snapshot().await["revision"], before["revision"], "nothing is stored");
    rules(&f, json!({"write": {"api.txt": NEW}}), json!({}));
    let answer = click(&f, &state, &seen, "resume").await.unwrap();
    assert_eq!(answer["duplicate"], false, "{answer}");
    ended(&f, "REVIEWED").await;
    assert_eq!(started(&f, "api"), 1);
    f.shutdown_current().await;
}

/// Two tasks that do not rest on each other, one after the other: once the first came to nothing, the second is not paid for.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_asked_for_the_rest_of_a_go_that_cannot_be_used() {
    let docs = json!({"id": "docs", "title": "docs", "agentId": "codex", "executionSpec": "交付 docs.txt", "targetFiles": ["docs.txt"],
        "writeScope": ["docs.txt"], "role": "implement", "acceptanceCriteria": ["核对 docs.txt 内容"], "dependsOn": []});
    let mut f = Fixture::setup_with(Point::StagedFirstItem, true, vec![docs]).await;
    script(&f, "PASS", json!({}));
    let state = f.restart().await;
    let one = |conn: &mut rusqlite::Connection| store::save_policy(conn, &json!({"workerConcurrency": 1})).map(|_| ());
    state.db.call(one).await.unwrap();
    let rest = f.preview(&state).await;
    click(&f, &state, &rest, "resume").await.unwrap();
    let mut before = ended(&f, "REVIEWED").await;
    for a in before["attempts"].as_array_mut().unwrap() {
        a["unfinished"] = json!(WHY);
    }
    f.save_snapshot(&before).await;
    let seen = f.preview(&state).await;
    assert_eq!(seen["continues"]["tasks"], json!(["api", "docs"]), "{seen}");
    rules(&f, json!({"exit": 1}), json!({"write": {"docs.txt": "docs again\n"}}));
    click(&f, &state, &seen, "resume").await.unwrap();
    let run = ended(&f, "REVIEWED").await;
    assert_eq!((started(&f, "api"), started(&f, "docs")), (1, 1), "{}", run["summary"]);
    assert!(s(&run, "summary").contains("这次续做已经做不成了，没有再派工"), "{}", run["summary"]);
    assert_eq!(run["candidateSha"], before["candidateSha"]);
    let seen = f.preview(&state).await;
    let left = |id: &str| arr(&seen["tasks"]).iter().find(|t| t["id"] == id).unwrap()["remaining"].clone();
    assert_eq!((left("api"), left("docs")), (json!(1), json!(2)), "only who was asked has a try less");
    f.shutdown_current().await;
}

/// The kernel was gone in the middle of a merge, and the user goes on with it instead: when that fails, the merge can be
/// asked for again as before.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_merge_that_was_cut_off_a_go_that_fails_leaves_a_delivery_that_waits() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let mut run = before.clone();
    (run["phase"], run["interruptedPhase"], run["publishIntent"]) =
        (json!("INTERRUPTED"), json!("PUBLISHING"), before["candidateSha"].clone());
    assert_eq!(as_interrupted(&run)[MERGE_LEFT], true, "what is half done is looked for, also when nobody could note it");
    run[MERGE_LEFT] = json!(true);
    f.save_snapshot(&run).await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"exit": 1}), json!({}));
    click(&f, &state, &seen, "resume").await.unwrap();
    ended(&f, "REVIEWED").await;
    let seen = f.preview(&state).await;
    assert!(has(&seen, "publish") && has(&seen, "resume"), "{seen}");
    let mark = |key: &str, run: &Value| {
        let mut run = run.clone();
        run[key] = json!(true);
        run
    };
    assert_eq!(as_interrupted(&mark(MERGE_LEFT, &before))[MERGE_LEFT], true, "what is half done is looked for");
    assert!(as_interrupted(&before)[MERGE_LEFT].is_null());
    assert!(f.snapshot().await[MERGE_LEFT].is_null(), "the click found nothing of it");
    merges(&mut f, &state, &seen, &before).await;
}

/// The end of a go is stored before its candidate is put away. A click meanwhile waits for that.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_click_waits_until_the_last_go_is_put_away() {
    let (mut f, state, before) = waiting("PASS", "REVIEWED").await;
    let seen = f.preview(&state).await;
    rules(&f, json!({"exit": 1}), json!({}));
    let pause = paused(&state, At::PutAway);
    click(&f, &state, &seen, "resume").await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), pause.reached.notified()).await.expect("the go did not end");
    let seen = f.preview(&state).await;
    let checked = paused(&state, At::Checked);
    let (st, session, asked) = (state.clone(), f.session_id.clone(), request(&seen, "resume"));
    let going = tokio::spawn(async move { recovery_ops::confirm(&st, &session, RUN_ID, &asked).await.map_err(|e| e.message) });
    tokio::time::timeout(Duration::from_secs(60), checked.reached.notified()).await.expect("the click did not come that far");
    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = None;
    checked.go.notify_one();
    // Never red for a slow machine: the click can only be found not to have waited.
    for _ in 0..50 {
        assert_eq!(f.snapshot().await["phase"], "REVIEWED", "the click is stored before the last go is put away");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!going.is_finished() && started(&f, "api") == 1, "it did not wait");
    pause.go.notify_one();
    going.await.unwrap().unwrap();
    ended(&f, "REVIEWED").await;
    assert_eq!(started(&f, "api"), 2);
    let (_, seen) = is_back(&f, &state, &before, 0).await;
    merges(&mut f, &state, &seen, &before).await;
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
    // The work tree of the go itself.
    let tree = |path: &str| super::made(&[], None, Some(path));
    assert_eq!(tree(&here)["path"], json!(here));
    assert_eq!(tree(&format!("{here}/no-such-folder")), Value::Null, "nobody is sent to a folder that is gone");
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
    // Taken in as it was: the branch of the go holds nothing that is not in the one before.
    run["candidateSha"] = json!("c");
    let same = run["attempts"].as_array_mut().unwrap().last_mut().unwrap();
    same["after"] = json!("c");
    let told = after_stop(&run).unwrap();
    assert!(!told.contains("of-the-go") && told.contains("没有做出新的"), "{told}");
}
