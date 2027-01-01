//! What becomes of the work tree of a member when its try is over, in every way that it can be: a whole try each, with
//! real git.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify, watch};

use super::accdlv2c2_tests::{init_src_repo, insert_thread_and_plan, make_run, run_git_ok, sample_task};
use super::complexity::Level;
use super::git_run::RunIntegration;
use super::lineup::Pinned;
use super::managed::{TaskState, get_thread};
use super::position_accept_tests::Env;
use super::receipt::Exit;
use super::worker::{Job, RunOutcome, lifecycle_with};
use super::wrap_up::{At, Pause};
use crate::process::cmdline::TooLong;
use crate::worktree::removing::meanwhile;
use crate::worktree::{Context, Worktrees};
use crate::worktree_quarantine::path_key;

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// Its work is taken into the candidate.
    Delivered,
    /// "Stop everything" while it is at work.
    Stopped,
    /// The program around it could not be set up.
    SetUp,
    /// What it is told does not fit on a command line.
    TooLong,
    /// The user ends its task when its result is being taken in.
    Late,
    /// What it says is a fault of the computer.
    Environment,
    /// It failed on its last try.
    Failed,
    /// Its first try is sent back, its second is taken.
    Again,
}

/// Everything in `dir` but git's own, byte for byte.
fn files_in(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let (mut all, mut open) = (BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            } else if entry.file_name() != ".git" {
                all.insert(entry.path().strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    all
}

async fn leave(what: &str, dir: &Path) {
    match what {
        "nothing" => {}
        "changed" => std::fs::write(dir.join("src/a.txt"), b"half\r\ndone\n").unwrap(),
        "untracked" => std::fs::write(dir.join("src/new.txt"), b"half\r\ndone\n").unwrap(),
        "ignored" => {
            std::fs::create_dir(dir.join("built")).unwrap();
            std::fs::write(dir.join("built/x.bin"), b"only\0here\r\n").unwrap();
        }
        "loose" => {
            run_git_ok(dir, &["commit", "--allow-empty", "-q", "-m", "of the member"]).await;
            run_git_ok(dir, &["reset", "-q", "--hard", "HEAD~1"]).await;
        }
        "locked" => {
            std::fs::write(dir.join("src/new.txt"), b"half\r\ndone\n").unwrap();
            run_git_ok(dir, &["worktree", "lock", "."]).await;
        }
        // It writes when its folder has the last name already, and something else has the one it had.
        "late" => meanwhile::set(|dir, going| {
            std::fs::write(going.join("src/late.txt"), b"half\r\ndone\n").unwrap();
            std::fs::create_dir(dir).unwrap();
        }),
        _ => panic!("{what}"),
    }
}

struct Seen {
    ctx: Context,
    /// The files when the member had ended.
    files: BTreeMap<PathBuf, Vec<u8>>,
}

/// One task from its start to its end. The member leaves `what`.
async fn whole_try(e: &Env, tag: &str, base: &str, end: End, what: &'static str) -> (Vec<Seen>, Value, Arc<RunIntegration>) {
    let (run_id, plan_id, tid) = (format!("run_{tag}"), format!("p_{tag}"), format!("th_{tag}"));
    let candidate = Arc::new(RunIntegration::open(&e.f.workspace, &run_id).await.unwrap());
    let most = if end == End::Again { 3 } else { 1 };
    insert_thread_and_plan(e, (&run_id, &plan_id, &tid), "PENDING", most, base, vec![sample_task("t1")]).await;
    let mut run = make_run(e, &run_id, &plan_id, &tid, candidate.clone(), base, TaskState::Running).await;
    let (stop, abort) = watch::channel(false);
    run.abort = abort;
    let job = Job {
        thread_id: tid.clone(),
        task: sample_task("t1"),
        // One of the command line that crashes keeps its folder anyway.
        agent: json!({"id": "codex", "displayName": "Codex", "kind": if end == End::Delivered || end == End::Again { "cli" } else { "api" }}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.into(),
    };
    let (seen, calls, stop) = (Arc::new(std::sync::Mutex::new(Vec::new())), Arc::new(AtomicUsize::new(0)), Arc::new(stop));
    let into = seen.clone();
    lifecycle_with(&e.state, Arc::new(Mutex::new(run)), job, move |state, rt, _job, _th, ctx, _t, _p| {
        let (first, into, stop) = (calls.fetch_add(1, Ordering::SeqCst) == 0, into.clone(), stop.clone());
        async move {
            let dir = ctx.execution_path.clone();
            if first {
                leave(what, &dir).await;
            }
            if end == End::Delivered || !first {
                std::fs::write(dir.join("src/a.txt"), "delivered\n").unwrap();
            }
            into.lock().unwrap().push(Seen { ctx, files: files_in(&dir) });
            match end {
                End::Stopped => {
                    // As the stop of a conversation does to every member at work.
                    stop.send(true).unwrap();
                    rt.cancel();
                }
                End::Late => {
                    let pause = Arc::new(Pause { at: At::HandedIn, reached: Notify::new(), go: Notify::new() });
                    *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(pause.clone());
                    tokio::spawn(async move {
                        pause.reached.notified().await;
                        rt.cancel();
                        pause.go.notify_one();
                    });
                }
                End::Environment => rt.append(&state, "[配置缺失]\r\n"),
                // So that a change is not taken for the delivery.
                End::Again if first => rt.append(&state, "gave up\r\n"),
                _ => {}
            }
            let code = match end {
                End::Delivered | End::Late => 0,
                // Only a program that is no command line is tried again after it failed; one of those ended well here.
                End::Again => 0,
                _ => 1,
            };
            RunOutcome {
                exit: Exit { code: Some(code), timed_out: false, started: end != End::SetUp },
                abandoned: None,
                setup_failed: (end == End::SetUp).then(|| "没能准备好".into()),
                prompt_chars: 10,
                too_long: (end == End::TooLong).then_some(TooLong { units: 40_000, limit: 32_767 }),
            }
        }
    })
    .await;
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    (seen, get_thread(&e.state, &tid).await.unwrap(), candidate)
}

/// Each thing a member may leave, and nothing at all, when its try comes to `end`.
async fn every_way_to_leave(end: End) {
    let e = Env::new().await;
    std::fs::write(e.f.workspace.join(".git/info/exclude"), "/built/\n").unwrap();
    let base = init_src_repo(&e).await;
    let trees = Worktrees::new(&e.state.data_dir);
    for (nth, what) in ["nothing", "changed", "untracked", "ignored", "loose"].into_iter().enumerate() {
        // A change of the file it was asked for, or a new one beside it, is what is delivered.
        if matches!(end, End::Delivered | End::Again) && what == "changed" {
            continue;
        }
        let case = format!("{end:?}, {what}");
        let (seen, thread, candidate) = whole_try(&e, &format!("{end:?}{nth}").to_lowercase(), &base, end, what).await;
        let delivered = matches!(end, End::Delivered | End::Again);
        assert_eq!(thread["status"], if delivered { "DONE" } else { "FAILED" }, "{case}: {thread}");
        let said = thread["latestLine"].as_str().unwrap();
        let words = match end {
            End::Delivered | End::Again => "已采集",
            End::Stopped | End::Late => "任务已被用户手动终止",
            End::TooLong => "说明太长",
            End::SetUp => "没能准备好",
            End::Environment => "已快速熔断",
            End::Failed => "已尝试 1/1 次",
        };
        assert!(said.contains(words) && !said.contains("删"), "{case}: {said}");

        let first = &seen[0];
        let (dir, name) = (&first.ctx.execution_path, first.ctx.execution_path.file_name().unwrap().to_string_lossy().into_owned());
        let beside: Vec<PathBuf> = std::fs::read_dir(dir.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(&format!("{name}-aside-")))
            .collect();
        let kept = match end {
            End::Delivered => what == "loose",
            _ => what != "nothing",
        };
        let branches =
            run_git_ok(&e.f.workspace, &["branch", "--list", &format!("agentoffice/{name}*"), "--format=%(refname:short)"]).await;
        let list = trees.quarantine_list().list().await;
        let list: Vec<_> = list.iter().filter(|one| one.path().contains(&name)).collect();
        if !kept {
            assert!(!dir.exists() && beside.is_empty() && branches.is_empty() && list.is_empty(), "{case}: {branches} {list:?}");
            candidate.close(false).await.unwrap();
            continue;
        }
        // Done again, it is beside the place of the second try, which is cleared.
        let at = match end {
            End::Again => {
                assert_eq!((seen.len(), dir.exists(), beside.len()), (2, false, 1), "{case}");
                &beside[0]
            }
            _ => dir,
        };
        assert_eq!(files_in(at), first.files, "{case}");
        assert_eq!(branches, format!("agentoffice/{}", at.file_name().unwrap().to_string_lossy()), "{case}");
        assert_eq!(list.len(), 1, "{case}: {list:?}");
        assert_eq!((list[0].kind(), path_key(Path::new(list[0].path()))), (Some("unsaved"), path_key(at)), "{case}");
        candidate.close(false).await.unwrap();
    }
    e.state.db.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_delivery_only_ignored_files_are_cleared_away() {
    every_way_to_leave(End::Delivered).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_of_everything_leaves_what_the_member_has() {
    every_way_to_leave(End::Stopped).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_was_not_set_up_leaves_what_it_has() {
    every_way_to_leave(End::SetUp).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fault_of_the_computer_leaves_what_the_member_has() {
    every_way_to_leave(End::Environment).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_last_try_that_failed_leaves_what_the_member_has() {
    every_way_to_leave(End::Failed).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_try_that_is_done_again_leaves_what_the_first_had_beside_it() {
    every_way_to_leave(End::Again).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_told_too_much_leaves_what_it_has() {
    every_way_to_leave(End::TooLong).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_ended_while_its_result_is_taken_in_leaves_what_the_member_has() {
    every_way_to_leave(End::Late).await;
}

/// The folder of the first try cannot be moved: there is no second one, nothing is gone, and the user is told where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_try_whose_folder_cannot_be_moved_is_not_done_again() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let (seen, thread, candidate) = whole_try(&e, "stuck", &base, End::Again, "locked").await;
    let (ctx, said) = (&seen[0].ctx, thread["latestLine"].as_str().unwrap());
    assert_eq!((seen.len(), thread["status"].as_str()), (1, Some("FAILED")), "{thread}");
    let told = format!("上一次的改动原样留在工作树 `{}`", ctx.execution_path.to_string_lossy());
    assert!(said.contains(&told) && said.contains("git worktree lock"), "{said}");
    assert_eq!(files_in(&ctx.execution_path), seen[0].files);
    assert_eq!(std::fs::read_dir(ctx.execution_path.parent().unwrap()).unwrap().count(), 1);
    let branches = run_git_ok(&e.f.workspace, &["branch", "--list", "agentoffice/th_stuck*", "--format=%(refname:short)"]).await;
    assert_eq!(Some(branches), ctx.branch_name);
    let list = Worktrees::new(&e.state.data_dir).quarantine_list().list().await;
    assert!(list.iter().any(|one| path_key(Path::new(one.path())) == path_key(&ctx.execution_path) && one.reason().contains("没能重做")));
    candidate.close(false).await.unwrap();
    e.state.db.close();
}

/// The folder of the first try got something at the last moment and cannot have its name back: the user is told the one it
/// has now.
#[tokio::test]
async fn a_try_whose_folder_has_another_name_now_is_told_by_that() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let (seen, thread, candidate) = whole_try(&e, "renamed", &base, End::Again, "late").await;
    let (dir, said) = (&seen[0].ctx.execution_path, thread["latestLine"].as_str().unwrap());
    assert_eq!((seen.len(), thread["status"].as_str()), (1, Some("FAILED")), "{thread}");
    let going = dir.with_file_name("th_renamed.deleting");
    assert_eq!(std::fs::read(going.join("src/late.txt")).unwrap(), b"half\r\ndone\n");
    assert!(said.contains(&format!("上一次的改动原样留在工作树 `{}`", going.display())), "{said}");
    let list = Worktrees::new(&e.state.data_dir).quarantine_list().list().await;
    assert!(list.iter().any(|one| path_key(Path::new(one.path())) == path_key(dir)), "{list:?}");
    candidate.close(false).await.unwrap();
    e.state.db.close();
}

/// The result that a position had refused is in the candidate now.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_result_is_collected_again_only_ignored_files_are_cleared_away() {
    let e = Env::new().await;
    std::fs::write(e.f.workspace.join(".git/info/exclude"), "/built/\n").unwrap();
    let base = init_src_repo(&e).await;
    let trees = Worktrees::new(&e.state.data_dir);
    for (what, kept) in [("nothing", false), ("ignored", false), ("changed", true), ("untracked", true), ("loose", true)] {
        let ctx = trees.prepare(&e.state.db, &e.f.workspace, "s_recollect", what, Some(&base)).await.unwrap();
        leave(what, &ctx.execution_path).await;
        let files = files_in(&ctx.execution_path);
        super::position_limits::cleanup_recollected(&e.state, &ctx).await;
        assert_eq!(ctx.execution_path.exists(), kept, "{what}");
        let list = trees.quarantine_list().list().await;
        assert_eq!(list.iter().any(|one| path_key(Path::new(one.path())) == path_key(&ctx.execution_path)), kept, "{what}");
        if kept {
            assert_eq!(files_in(&ctx.execution_path), files, "{what}");
        }
    }
    e.state.db.close();
}

/// From the first git command after the folder was made there is a file in it, as a hook of the project leaves one.
fn something_comes_in(workspace: &Path, made: impl Fn() + Send + Sync + 'static) -> crate::worktree::started::Before {
    let (workspace, dir) = (workspace.to_path_buf(), std::sync::Mutex::new(None::<PathBuf>));
    crate::worktree::started::before_each(move |cwd, args| {
        if cwd != workspace {
            return;
        }
        let mut dir = dir.lock().unwrap();
        if args.starts_with(&["worktree", "add", "-b"]) && args[3].contains("th_unbegun") {
            *dir = Some(args[4].into());
            made();
        } else if let Some(dir) = dir.take_if(|dir| dir.is_dir()) {
            std::fs::write(dir.join("src/hook.txt"), "only here\n").unwrap();
        }
    })
}

/// A member that never began: its task was ended while its folder was made, or its start could not be stored.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_never_began_leaves_what_is_in_its_folder() {
    for ended in [true, false] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let (run_id, tid) = ("run_unbegun", "th_unbegun");
        let candidate = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        insert_thread_and_plan(&e, (run_id, "p_unbegun", tid), "PENDING", 1, &base, vec![sample_task("t1")]).await;
        let mut run = make_run(&e, run_id, "p_unbegun", tid, candidate.clone(), &base, TaskState::Running).await;
        if !ended {
            run.evidence.insert(super::take_back::CARD_BEFORE.into(), json!({}));
            for change in ["INSERT", "UPDATE"] {
                e.sql(format!(
                    "CREATE TRIGGER no_start_{change} BEFORE {change} ON app_settings WHEN NEW.key LIKE 'orchestration_run:%'
                     AND json_array_length(NEW.value_json, '$.attempts') > 0 BEGIN SELECT RAISE(ABORT, 'storage failed'); END;"
                ))
                .await;
            }
        }
        let job = Job {
            thread_id: tid.into(),
            task: sample_task("t1"),
            agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
            pinned: Pinned::for_test(json!({"agent": "codex"})),
            level: Level::Medium,
            base: base.clone(),
        };
        let state = e.state.clone();
        let end = move || {
            if ended {
                state.orchestrator.registry().runtime(tid).unwrap().cancel();
            }
        };
        {
            let _hook = something_comes_in(&e.f.workspace, end);
            lifecycle_with(&e.state, Arc::new(Mutex::new(run)), job, |_s, _r, _j, _t, _c, _n, _p| async { panic!("it began") }).await;
        }
        let said = get_thread(&e.state, tid).await.unwrap()["latestLine"].as_str().unwrap().to_string();
        assert!(said.contains(if ended { "任务已取消" } else { "没能记下这一轮已经开始" }), "{said}");
        let trees = Worktrees::new(&e.state.data_dir);
        let dir = trees.base().join(&e.f.session_id).join(tid);
        assert_eq!(std::fs::read_to_string(dir.join("src/hook.txt")).unwrap_or_default(), "only here\n", "ended: {ended}");
        assert!(trees.quarantine_list().list().await.iter().any(|one| path_key(Path::new(one.path())) == path_key(&dir)));
        candidate.close(false).await.unwrap();
        e.state.db.close();
    }
}
