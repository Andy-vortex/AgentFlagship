//! What is said about work that was kept is true when it is said: after a cleanup that came half way, after a merge, for a
//! run with no change, after a resume, and of who used the stash.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::accdlv2c2_tests::{
    First, ended_as, init_src_repo, insert_thread_and_plan, make_pinned_commit, make_run, reworked_once, run_git_ok, sample_task, store,
    stored_run,
};
use super::complexity::Level;
use super::git_run::RunIntegration;
use super::kept_refs::tests::{SHELLS, commands, paste};
use super::lineup::Pinned;
use super::managed::TaskState;
use super::position_accept_tests::Env;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use super::worker::{Job, RunOutcome, lifecycle_with};
use super::{carry_on, finish, kept_refs, recovery_ops, runs};
use crate::worktree::{self, Answers, Context, Worktrees};

async fn is_there(e: &Env, reference: &str) -> bool {
    Answers::never_reused().tip(&e.f.workspace, reference).await.unwrap().is_some()
}

async fn messages(e: &Env) -> Vec<String> {
    let sid = e.f.session_id.clone();
    let all = e.state.db.call(move |conn| crate::repo::list_messages(conn, &sid)).await.unwrap();
    all.iter().map(|m| m["content"].as_str().unwrap_or_default().to_string()).collect()
}

/// A run is settled after a restart only as the one its card approved: `run_<plan>`.
async fn as_approved(e: &Env, plan: &str, run: &mut Value) {
    e.sql(format!(
        "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.planId', '{plan}') WHERE plan_payload_json IS NOT NULL"
    ))
    .await;
    run["planId"] = json!(plan);
}

// B1 and N1 ---------------------------------------------------------------------------------------------------------

/// The folder is deleted and the branch cannot be: the words name what is there, the attempt is FAILED on record, and so
/// it is not taken for one that was sent back.
#[tokio::test]
async fn b1_n1_a_cleanup_that_came_half_way_is_told_as_it_is_and_recorded_as_failed() {
    for locked in [true, false] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let (run_id, tid) = ("run_b1", "th_b1");
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, run_id).await.unwrap());
        insert_thread_and_plan(&e, (run_id, "p_b1", tid), "PENDING", 6, &base, vec![sample_task("t1")]).await;
        if !locked {
            // The ref of the attempt cannot be written: nothing is deleted at all.
            let prefix = worktree::kept_ref_prefix(run_id);
            run_git_ok(&e.f.workspace, &["update-ref", prefix.trim_end_matches('/'), &base]).await;
        }
        let run = Arc::new(Mutex::new(make_run(&e, run_id, "p_b1", tid, integ.clone(), &base, TaskState::Running).await));
        let job = Job {
            thread_id: tid.into(),
            task: sample_task("t1"),
            agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
            pinned: Pinned::for_test(json!({"agent": "codex"})),
            level: Level::Medium,
            base,
        };
        let seen = Arc::new(std::sync::Mutex::new(None::<Context>));
        let calls = Arc::new(AtomicUsize::new(0));
        let (s, c, git_dir) = (seen.clone(), calls.clone(), e.f.workspace.join(".git"));
        lifecycle_with(&e.state, run.clone(), job, move |_st, _rt, _job, _th, ctx, _t, _p| {
            c.fetch_add(1, Ordering::SeqCst);
            *s.lock().unwrap() = Some(ctx.clone());
            let git_dir = git_dir.clone();
            async move {
                run_git_ok(&ctx.execution_path, &["commit", "--allow-empty", "-m", "of the member"]).await;
                // With a draft in it the folder would stay, and nothing come half way.
                if !locked {
                    std::fs::write(ctx.execution_path.join("src/draft.txt"), "没提交的草稿\n").unwrap();
                }
                if locked {
                    let lock = git_dir.join("refs/heads").join(format!("{}.lock", ctx.branch_name.as_deref().unwrap()));
                    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
                    std::fs::write(lock, "").unwrap();
                }
                // Not the file it was asked for: sent back.
                RunOutcome {
                    exit: Exit { code: Some(0), timed_out: false, started: true },
                    abandoned: None,
                    setup_failed: None,
                    prompt_chars: 10,
                    too_long: None,
                }
            }
        })
        .await;
        let ctx = seen.lock().unwrap().clone().unwrap();
        let branch = ctx.branch_name.clone().unwrap();
        let _ = std::fs::remove_file(e.f.workspace.join(".git/refs/heads").join(format!("{branch}.lock")));
        let thread = super::managed::get_thread(&e.state, tid).await.unwrap();
        assert_eq!((&thread["status"], calls.load(Ordering::SeqCst)), (&json!("FAILED"), 1), "{thread}");
        let said = thread["latestLine"].as_str().unwrap();
        assert_eq!(ctx.execution_path.is_dir(), !locked, "{said}");
        assert_eq!(said.contains("原样留在工作树"), !locked, "{said}");
        assert_eq!(said.contains("已经删掉了，里面如果有没提交的改动，也一起没了"), locked, "{said}");
        let snap = run.lock().await.snapshot("RUNNING", None);
        assert_eq!(snap["attempts"][0]["receipt"], json!("FAILED"), "N1: {}", snap["attempts"]);
        assert_eq!(stored_run(&e, run_id).await["attempts"][0]["receipt"], json!("FAILED"), "N1, stored");
        if locked {
            let reference = snap[carry_on::KEPT_REFS][0]["ref"].as_str().unwrap();
            assert!(said.contains(reference) && is_there(&e, reference).await, "{said}");
            assert!(said.contains(&format!("分支 `{branch}` 还在")) && is_there(&e, &format!("refs/heads/{branch}")).await, "{said}");
        }
        let _ = integ.close(false).await;
    }
}

/// A result that did not get into the candidate is said to be in its folder only while that is there.
#[test]
fn b1_a_refused_result_is_not_said_to_be_in_a_folder_that_is_gone() {
    let dir = crate::util::test_dir("dlv2e-refused");
    let path = dir.join("tree");
    std::fs::create_dir(&path).unwrap();
    let attempt = json!({"receipt": "PASSED", "refused": "钩子没有放行", "path": path.to_string_lossy(), "branch": "agentoffice/th"});
    let there = carry_on::stage_refused_note(&attempt).unwrap();
    assert!(there.contains("成果留在工作树") && there.contains("可直接从该目录取用"), "{there}");
    std::fs::remove_dir(&path).unwrap();
    let gone = carry_on::stage_refused_note(&attempt).unwrap();
    assert!(gone.contains("现在已经不在了") && !gone.contains("成果留在") && !gone.contains("取用"), "{gone}");
}

// B2 ---------------------------------------------------------------------------------------------------------------

/// The ways a merge is recorded, `finish` and `settle`: the refs go, and with them each offer of them made before, in the chat and
/// on the threads. One that could not be deleted is there still, and its offer stays.
#[tokio::test]
async fn b2_a_merge_takes_back_every_offer_of_what_it_deletes() {
    for by_finish in [true, false] {
        let e = Env::new().await;
        let (run_ref, _ctx, thread) = reworked_once(&e, "run_b2", First::Commits, None).await;
        let kept = run_ref.lock().await.evidence[carry_on::KEPT_REFS][0]["ref"].as_str().unwrap().to_string();
        let (stuck, tip) = make_pinned_commit(&e.f.workspace, &run_ref.lock().await.candidate_sha.clone(), "run_b2", "stuck", b"x\n").await;
        let one = json!({"attempt": 2, "attemptId": "stuck", "taskId": "t1", "ref": stuck, "sha": tip});
        kept_refs::note(&mut *run_ref.lock().await, one);
        // As told by an end before, and by a try that could not be put away.
        let looked = kept_refs::look(&e.state, "run_b2", &run_ref.lock().await.snapshot("BLOCKED", None)).await;
        let told = carry_on::kept_refs_note(&looked).unwrap();
        assert!(told.contains("保留了 2 份") && told.contains(&kept) && told.contains(&stuck) && told.contains(&tip[..12]), "{told}");
        let (sid, content) = (e.f.session_id.clone(), told.clone());
        let add = move |conn: &mut rusqlite::Connection| {
            super::store::add_message(conn, &sid, ("system", "恢复检查"), "SYSTEM_EVENT", &content).map(|_| ())
        };
        e.state.db.call(add).await.unwrap();
        let line = format!("提交过的内容同时已另存在引用 `{kept}`（提交 `x`）。");
        let patch = json!({"latestLine": line, "reworkReason": line, "receipt": {"status": "FAILED", "summary": line}});
        super::managed::update_thread(&e.state, "th_run_b2", patch).await;
        let lock = e.f.workspace.join(".git").join(format!("{stuck}.lock"));
        std::fs::write(&lock, "").unwrap();

        if by_finish {
            let mut run = run_ref.lock().await;
            let sha = run.candidate_sha.clone();
            finish::report(&e.state, &mut run, std::slice::from_ref(&thread), &sha, false, ended_as("PUBLISHED")).await;
        } else {
            let mut snap = run_ref.lock().await.snapshot("PUBLISHED", None);
            as_approved(&e, "b2", &mut snap).await;
            snap["settled"] = json!(false);
            e.state.db.call(move |conn| runs::save_run(conn, "run_b2", &snap).map(|_| ())).await.unwrap();
            let run = stored_run(&e, "run_b2").await;
            assert!(recovery_ops::settle(&e.state, &run, "已核对：已经合入。").await, "{run}");
        }
        let _ = std::fs::remove_file(lock);
        assert!(!is_there(&e, &kept).await && is_there(&e, &stuck).await);
        let took_back = |text: &str| text.contains(&format!("引用 `{kept}`（已随合入清理，取回命令不再可用）"));
        let all = messages(&e).await;
        let now = all.iter().find(|m| m.contains("保留了 2 份")).unwrap();
        assert!(took_back(now), "{now}");
        assert!(now.contains(&format!("引用 `{stuck}`（提交")), "still there, still offered: {now}");
        let thread = super::managed::get_thread(&e.state, "th_run_b2").await.unwrap();
        for text in [&thread["latestLine"], &thread["reworkReason"], &thread["receipt"]["summary"]] {
            assert!(took_back(text.as_str().unwrap()), "{thread}");
        }
        assert_eq!(thread["receipt"]["status"], json!("FAILED"), "only the words change");
    }
}

/// A run with no change deletes nothing and says where it is, at its end and where that end is recorded after a restart.
#[tokio::test]
async fn b2_a_run_with_no_change_keeps_the_refs_and_tells_of_them() {
    for by_finish in [true, false] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_b2n").await.unwrap());
        insert_thread_and_plan(&e, ("run_b2n", "p_b2n", "th_b2n"), "DONE", 6, &base, vec![sample_task("t1")]).await;
        let (kept, tip) = make_pinned_commit(&e.f.workspace, &base, "run_b2n", "att1", b"only here\n").await;
        let mut run = make_run(&e, "run_b2n", "p_b2n", "th_b2n", integ, &base, TaskState::Done).await;
        let one = json!({"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": kept, "sha": tip});
        kept_refs::note(&mut run, one);
        if by_finish {
            store(&e, &run).await;
            finish::report(&e.state, &mut run, &[], &base, false, ended_as("NO_CHANGES")).await;
        } else {
            let mut snap = run.snapshot("NO_CHANGES", None);
            as_approved(&e, "b2n", &mut snap).await;
            snap["settled"] = json!(false);
            e.state.db.call(move |conn| runs::save_run(conn, "run_b2n", &snap).map(|_| ())).await.unwrap();
            let run = stored_run(&e, "run_b2n").await;
            assert!(recovery_ops::settle(&e.state, &run, "没有需要合入的改动。").await, "{run}");
        }
        assert!(is_there(&e, &kept).await, "the only copy");
        let stored = stored_run(&e, "run_b2n").await;
        assert_eq!(stored["phase"], json!("NO_CHANGES"));
        let summary = stored["summary"].as_str().unwrap();
        println!("{summary}");
        assert!(summary.contains("保留了 1 份") && summary.contains(&kept), "{summary}");
        assert!(messages(&e).await.iter().any(|m| m.contains(&kept)));
        paste(SHELLS[0], &e.f.root, &commands(summary, "取回：")[0]).unwrap();
        let got = run_git_ok(&e.f.workspace, &["for-each-ref", "--format=%(objectname)", "refs/heads/recovered-*"]).await;
        assert_eq!(got, tip);
    }
}

// B3 ---------------------------------------------------------------------------------------------------------------

/// The record only grows, whoever stores the run; and a ref that nobody recorded, for the kernel ended in between, is
/// told with its attempt and commit all the same.
#[tokio::test]
async fn b3_the_record_only_grows_and_the_repository_has_the_last_word() {
    let e = Env::new().await;
    let base = init_src_repo(&e).await;
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_b3").await.unwrap());
    let mut run = make_run(&e, "run_b3", "p_b3", "th_b3", integ.clone(), &base, TaskState::Failed).await;
    let (first, tip1) = make_pinned_commit(&e.f.workspace, &base, "run_b3", "att1", b"1\n").await;
    kept_refs::note(&mut run, json!({"attempt": 1, "attemptId": "att1", "taskId": "t1", "ref": first, "sha": tip1}));
    store(&e, &run).await;
    // A run that was built anew knows nothing of it, and records one of its own.
    run.evidence.remove(carry_on::KEPT_REFS);
    let (second, tip2) = make_pinned_commit(&e.f.workspace, &base, "run_b3", "att2", b"2\n").await;
    let two = json!({"attempt": 2, "attemptId": "att2", "taskId": "t1", "ref": second, "sha": tip2});
    for _ in 0..2 {
        kept_refs::note(&mut run, two.clone());
        store(&e, &run).await;
    }
    let refs = |run: &Value| run[carry_on::KEPT_REFS].as_array().unwrap().iter().map(|k| k["ref"].clone()).collect::<Vec<_>>();
    assert_eq!(refs(&stored_run(&e, "run_b3").await), [json!(first), json!(second)]);
    // Pinned, and the kernel ended before it was recorded.
    let (third, tip3) = make_pinned_commit(&e.f.workspace, &base, "run_b3", "att3", b"3\n").await;
    run.attempts_mut().push(json!({"id": "att3", "taskId": "t1", "threadId": "th_b3"}));
    let mut snap = run.snapshot("INTERRUPTED", None);
    snap["calls"] = json!([{"id": "att3", "attempt": 3}]);
    let looked = kept_refs::look(&e.state, "run_b3", &snap).await;
    let text = carry_on::kept_refs_note(&looked).unwrap();
    assert!(text.contains("保留了 3 份") && text.contains(&first) && text.contains(&second), "{text}");
    assert!(text.contains(&format!("第 3 次尝试：引用 `{third}`（提交 `{}`）", &tip3[..12])), "{text}");
    // The user deleted one with the command that was shown.
    paste(SHELLS[0], &e.f.root, &commands(&text, "不要了可删：")[0]).unwrap();
    let text = carry_on::kept_refs_note(&kept_refs::look(&e.state, "run_b3", &snap).await).unwrap();
    assert!(text.contains("保留了 2 份") && text.contains("另有 1 份当时另存过"), "{text}");
    let _ = integ.close(false).await;
}

// B4 ---------------------------------------------------------------------------------------------------------------

async fn judged(worktrees: &Worktrees, ctx: &Context, before: Option<String>) -> Value {
    let (thread, task) = (json!({"id": "th-b4", "title": "t", "attempt": 1, "maxAttempts": 6}), sample_task("t1"));
    let input = ReceiptInput {
        thread: &thread,
        task: &task,
        ctx: Some(ctx),
        exit: &Exit { code: Some(0), timed_out: false, started: true },
        log: "ok",
        aborted: false,
        checkpoint: false,
        started_at: crate::util::now_ms() - 50,
        agent: "codex",
        goal: "修改 a.txt",
        prior: &[],
        assistant: "ok",
    };
    receipt_with(input, worktrees, ReceiptMeta { timeout_s: 600, stash_before: Some(before), ..Default::default() }).await
}

/// Puts a change of `dir` into the stash.
async fn put_away(dir: &Path, args: &[&str]) {
    std::fs::write(dir.join("src/a.txt"), "半成品\n").unwrap();
    run_git_ok(dir, &[&["stash", "push"], args].concat()).await;
}

/// Who stashed is told by the branch Git writes into each entry; what cannot be told is not held against the member.
#[tokio::test]
async fn b4_only_a_stash_of_the_member_itself_is_its_drift() {
    // (who, in this order; whether there was an entry before; whether it is drift)
    for (who, earlier, drift) in [
        (&["user"][..], false, false),
        (&["other"], false, false),
        (&["mine"], false, true),
        (&["user"], true, false),
        (&["mine"], true, true),
        (&["mine", "user"], true, true),
        (&["user", "mine", "other"], false, true),
        (&["mine unnamed"], true, true),
        // The one from before is gone, so that nobody knows which are new.
        (&["pop", "mine"], true, false),
    ] {
        let e = Env::new().await;
        let base = init_src_repo(&e).await;
        let worktrees = Worktrees::new(&e.f.root);
        let of = async |thread: &str| worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, thread, Some(&base)).await.unwrap();
        let (mine, other) = (of("th-b4").await, of("th-b4-other").await);
        if earlier {
            // Made on the branch of the member: only that it is older tells it apart.
            put_away(&mine.execution_path, &["-m", "from before"]).await;
        }
        let before = Answers::never_reused().tip(&mine.execution_path, "refs/stash").await.unwrap();
        for one in who {
            match *one {
                "user" => put_away(&e.f.workspace, &["-m", "user"]).await,
                "other" => put_away(&other.execution_path, &["-m", "other"]).await,
                "mine" => put_away(&mine.execution_path, &["-m", "mine"]).await,
                "mine unnamed" => put_away(&mine.execution_path, &[]).await,
                _ => drop(run_git_ok(&e.f.workspace, &["stash", "drop"]).await),
            }
        }
        std::fs::write(mine.execution_path.join("src/a.txt"), "照着做的\n").unwrap();
        let receipt = judged(&worktrees, &mine, before).await;
        let said = receipt["summary"].as_str().unwrap_or_default();
        assert_eq!(receipt["status"] == "FAILED", drift, "{who:?}, one before: {earlier}: {receipt}");
        assert_eq!(receipt["status"] == "PASSED", !drift, "{who:?}, one before: {earlier}: {receipt}");
        if drift {
            let at = who.iter().rev().position(|w| w.starts_with("mine")).unwrap();
            assert!(said.contains(&format!("stash@{{{at}}}")) && said.contains("原样保留"), "{who:?}: {said}");
            let list = paste(SHELLS[0], &e.f.root, &commands(said, "查看：")[0]).unwrap();
            let named = list.lines().nth(at).unwrap();
            assert!(named.contains(mine.branch_name.as_deref().unwrap()), "{named}");
            assert!(mine.execution_path.is_dir());
        }
    }
}
