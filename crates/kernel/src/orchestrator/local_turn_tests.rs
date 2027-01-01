//! Whose turn it is on a local folder project (L4b): approvals, dispatches, refreshes and deletions
//! of every session and every process take turns; the next stage of a plan goes on over this
//! program's own syncs and nothing else; a planning reads the copy, never the user's folder.

use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use serde_json::{Value, json};

use super::complexity::{Assessment, Level};
use super::dispatch::{DispatchOptions, dispatch};
use super::intent;
use super::local_run_tests::{Fixture, files, git, task};
use super::{approve, exit_confirm, mention};
use crate::local::{lock, registry, work};
use crate::repo;
use crate::server::Shared;

const FIXED: [&str; 4] = ["-c", "user.name=AgentOffice", "-c", "user.email=agentoffice@localhost.invalid"];

/// Another kernel process on the same data folder.
fn other_process(f: &Fixture) -> Shared {
    exit_confirm::test_state_in(&f.data, crate::pty::PtyManager::new)
}

async fn close(state: Shared) {
    tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
}

async fn project(f: &Fixture) -> registry::LocalProject {
    work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap()
}

// ---- L7 acceptance, x1 to x4 ----

#[tokio::test(flavor = "multi_thread")]
async fn x1_the_next_stage_after_another_plan_synced_the_folder() {
    let f = Fixture::new("x1").await;
    let delivered = f.head().await;
    f.card("plan_next", json!({"previousStageSha": delivered})).await;
    std::fs::write(f.user.join("别的.txt"), "两阶段之间改的\n").unwrap();
    f.card("plan_b", json!({})).await;
    f.approve("plan_b").await.unwrap();
    let (_, ctl) = f.state.orchestrator.registry().run("run_plan_b").unwrap();
    ctl.feedback.store(true, SeqCst); // plan_b ended, nothing merged
    let got = f.approve("plan_next").await;
    f.end().await;
    assert_eq!(got, Ok(()));
}

#[tokio::test(flavor = "multi_thread")]
async fn x2_the_next_stage_after_an_approval_whose_caller_went_away() {
    let f = Fixture::new("x2").await;
    let delivered = f.head().await;
    f.card("plan_next", json!({"previousStageSha": delivered})).await;
    std::fs::write(f.user.join("别的.txt"), "两阶段之间改的\n").unwrap();
    let moved = async {
        while f.head().await == delivered {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! { biased; _ = moved => {}, r = f.approve("plan_next") => println!("X2 finished first {r:?}") }
    let got = f.approve("plan_next").await;
    f.end().await;
    assert_eq!(got, Ok(()));
}

#[tokio::test(flavor = "multi_thread")]
async fn x3_callers_that_go_away_leave_no_lock_and_a_usable_mirror() {
    let f = Fixture::new("x3").await;
    let folder = f.user.to_string_lossy().into_owned();
    for (i, ms) in [1u64, 20, 60, 120, 200, 300].into_iter().enumerate() {
        std::fs::write(f.user.join("别的.txt"), format!("{i}\n")).unwrap();
        let _ = tokio::time::timeout(Duration::from_millis(ms), work::approve_now(&f.state, &folder)).await;
    }
    let held = tokio::time::timeout(Duration::from_secs(60), work::approve_now(&f.state, &folder)).await.expect("deadlock").unwrap();
    assert_eq!(held.1["originalSha"], json!(f.head().await));
    assert_eq!(git(&f.mirror, &["show", "HEAD:别的.txt"]).await, "5");
    assert_eq!(git(&f.mirror, &["status", "--porcelain"]).await, "");
    drop(held);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn x4_two_sessions_approving_the_same_folder_at_once() {
    let f = Fixture::new("x4").await;
    let root = f.user.to_path_buf();
    let other = f
        .state
        .db
        .call(move |conn| {
            let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(true) };
            let session = repo::create_session(conn, new, &root.to_string_lossy(), "claude")?;
            let sid = session["id"].as_str().unwrap().to_string();
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                 VALUES ('m_user2', ?1, 'user', '用户', 'USER_TEXT', '改说明', '[]', 1)",
                [&sid],
            )?;
            Ok(sid)
        })
        .await
        .unwrap();
    f.card("plan_a", json!({})).await;
    f.card("plan_b", json!({"originMessageId": "m_user2"})).await;
    let sid = other.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE messages SET session_id = ?1 WHERE id = 'msg_plan_b'", [sid])?)).await.unwrap();
    let request = json!({"planId": "plan_b", "revisionCount": 0});
    let (a, b) = tokio::join!(f.approve("plan_a"), approve::as_shown(&f.state, &other, &request));
    assert_eq!([&a, &b].iter().filter(|r| r.is_ok()).count(), 1, "{a:?} {b:?}");
    assert!([a, b].into_iter().find_map(Result::err).unwrap().contains("还有一轮任务没结束"));
    assert_eq!(f.state.orchestrator.registry().all().len(), 1);
    f.end().await;
}

/// The window is closed or loaded again right after 批准: the request's handler is dropped halfway.
async fn approve_and_leave(f: &Fixture, plan: &str) -> Value {
    let run_id = format!("run_{plan}");
    let shown = super::shown::plan_card(&f.state, &f.session, plan, None, &json!({})).await.unwrap()["digest"].clone();
    let request = crate::run_routes::approve_plan(
        axum::extract::State(f.state.clone()),
        axum::extract::Path(f.session.clone()),
        axum::http::HeaderMap::new(),
        axum::body::Body::from(json!({"planId": plan, "revisionCount": 0, "shown": shown}).to_string()),
    );
    let registered = async {
        while f.state.orchestrator.registry().run(&run_id).is_none() {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! { biased; _ = registered => {}, _ = request => panic!("the request ended before it could be left") }
    for _ in 0..600 {
        match f.run(&run_id).await {
            Some(run) if run["phase"] != "PREPARING" => return run,
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    panic!("the run stands still: {:?}", f.run(&run_id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_whose_window_is_closed_still_starts_its_run() {
    let f = Fixture::new("l6-left").await;
    f.card("plan_a", json!({})).await;
    let run = approve_and_leave(&f, "plan_a").await;
    assert_eq!((&run["phase"], &run["targetKind"]), (&json!("RUNNING"), &json!("localFolder")), "{run}");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_in_a_git_project_whose_window_is_closed_still_starts_its_run() {
    let f = Fixture::new("l6-left-git").await;
    let repo = crate::util::test_dir("l6-left-repo");
    std::fs::write(repo.join("说明.txt"), "第一版\n").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]).await;
    git(&repo, &["add", "."]).await;
    git(&repo, &[&FIXED[..], &["-c", "commit.gpgsign=false", "commit", "-qm", "init"]].concat()).await;
    let (sid, path) = (f.session.clone(), repo.to_string_lossy().into_owned());
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, path])?)).await.unwrap();
    f.card("plan_a", json!({})).await;
    let run = approve_and_leave(&f, "plan_a").await;
    assert_eq!(run["phase"], "RUNNING", "{run}");
    assert!(run["targetKind"].is_null(), "{run}");
    f.end().await;
}

// ---- the lock ----

#[tokio::test(flavor = "multi_thread")]
async fn nothing_moves_the_copy_while_somebody_holds_the_project() {
    let f = Fixture::new("l4b-held").await;
    let project = project(&f).await;
    let folder = f.user.to_string_lossy().into_owned();
    let held = work::hold(&f.state, &folder).await.unwrap().unwrap();
    // Seen from this process, from another one, and by the two that do not wait.
    let other = other_process(&f);
    for state in [&f.state, &other] {
        assert_eq!(work::claim(state, &project, false).await.unwrap_err().code, Some("LOCAL_PROJECT_IN_USE"));
    }
    assert!(lock::project(&f.data, &project.id).unwrap().is_none(), "the file half");
    assert!(work::turn(&project.mirror_path).try_lock().is_err(), "the half in this process");
    assert!(tokio::time::timeout(Duration::from_secs(1), work::hold(&f.state, &folder)).await.is_err(), "a second hold beside the first");
    drop(held);
    drop(work::claim(&other, &project, false).await.unwrap());

    // Held by a process this one knows nothing about.
    let foreign = lock::project(&f.data, &project.id).unwrap().unwrap();
    assert!(work::claim(&f.state, &project, false).await.is_err());
    assert!(tokio::time::timeout(Duration::from_secs(1), work::hold(&f.state, &folder)).await.is_err());
    drop(foreign);
    assert!(work::hold(&f.state, &folder).await.unwrap().is_some());
    close(other).await;
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_in_another_process_keeps_the_copy_where_it_is() {
    let f = Fixture::new("l4b-elsewhere").await;
    let project = project(&f).await;
    let other = other_process(&f);
    *other.cli_store.write().unwrap() = f.state.cli_store.read().unwrap().clone();
    let busy = other.orchestrator.registry().try_acquire("/elsewhere", "codex", 1, None).unwrap();
    // As the MCP tool `dispatch_worker` does it.
    let options = DispatchOptions { run_id: "run_mcp".into(), ..Default::default() };
    dispatch(&other, &f.session, &[task()], "改说明", options).await.unwrap();
    let head = f.head().await;
    std::fs::write(f.user.join("别的.txt"), "又改了\n").unwrap();
    f.card("plan_a", json!({})).await;
    let refused = f.approve("plan_a").await.unwrap_err();
    assert!(refused.contains("还有一轮任务没结束"), "{refused}");
    assert!(work::claim(&f.state, &project, false).await.is_err(), "refresh and delete");
    assert_eq!(f.head().await, head);

    let (run, ctl) = other.orchestrator.registry().run("run_mcp").unwrap();
    ctl.reported();
    f.approve("plan_a").await.unwrap();
    assert_ne!(f.head().await, head);
    let candidate = run.lock().await.integration.clone().unwrap();
    candidate.close(false).await.unwrap();
    drop(busy);
    close(other).await;
    f.end().await;
}

// The hold goes with the run into the dispatch: letting go of it in between starts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_run_starts_only_under_the_hold_of_its_approval() {
    let f = Fixture::new("l4b-handover").await;
    let folder = f.user.to_string_lossy().into_owned();
    let (hold, facts) = work::approve_now(&f.state, &folder).await.unwrap();
    let (sid, mut record) = (f.session.clone(), facts);
    record.insert("sessionId".into(), json!(sid));
    record.insert("phase".into(), json!("PREPARING"));
    record.insert("threadIds".into(), json!([]));
    f.state.db.call(move |conn| super::runs::save_run(conn, "run_given", &Value::Object(record))).await.unwrap();
    let options = |hold| DispatchOptions { run_id: "run_given".into(), hold, ..Default::default() };
    let refused = dispatch(&f.state, &f.session, &[task()], "改说明", options(None)).await.unwrap_err();
    assert!(refused.contains("没有继续占住"), "{refused}");
    assert!(f.state.orchestrator.registry().all().is_empty());
    dispatch(&f.state, &f.session, &[task()], "改说明", options(hold)).await.unwrap();
    assert_eq!(f.state.orchestrator.registry().all().len(), 1);
    assert!(lock::project(&f.data, &project(&f).await.id).unwrap().is_some(), "given back once the run is registered");
    f.end().await;
}

/// Starts `work` while someone else holds the project, deletes the project, lets go: its answer.
async fn deleted_meanwhile<F: Future<Output = Result<String, String>> + Send + 'static>(
    f: &Fixture,
    work: impl FnOnce(Shared, String) -> F,
) -> Result<String, String> {
    let project = project(f).await;
    let held = lock::project(&f.data, &project.id).unwrap().unwrap();
    let waiting = tokio::spawn(work(f.state.clone(), f.user.to_string_lossy().into_owned()));
    let in_line = async {
        while work::turn(&project.mirror_path).try_lock().is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    // Guards a hang only.
    tokio::time::timeout(Duration::from_secs(60), in_line).await.expect("it waits for its turn");
    let id = project.id.clone();
    f.state.db.call(move |conn| Ok(registry::remove(conn, &id)?)).await.unwrap();
    drop(held);
    waiting.await.unwrap()
}

// Neither an approval nor a planning that waited goes on in the user's own folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_deleted_while_somebody_waited_is_not_taken_for_a_git_one() {
    let f = Fixture::new("l4b-deleted").await;
    let got = deleted_meanwhile(&f, |state, folder| async move { work::hold(&state, &folder).await.map(|h| format!("{}", h.is_some())) });
    let refused = got.await.unwrap_err();
    assert!(refused.contains("刚刚被删除"), "{refused}");
    f.end().await;
    let f = Fixture::new("l4b-deleted-planning").await;
    let got = deleted_meanwhile(&f, |state, folder| async move { work::planning(&state, &folder).await.map(|p| p.folder) });
    let refused = got.await.unwrap_err();
    assert!(refused.contains("刚刚被删除"), "{refused}");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_waits_for_its_turn_too() {
    let f = Fixture::new("l4b-resumed").await;
    let foreign = lock::project(&f.data, &project(&f).await.id).unwrap().unwrap();
    let options = DispatchOptions { run_id: "run_resumed".into(), recovery: Some((None, vec![])), ..Default::default() };
    let tasks = [task()];
    let resuming = dispatch(&f.state, &f.session, &tasks, "改说明", options);
    let waited = tokio::time::timeout(Duration::from_secs(1), resuming).await;
    assert!(waited.is_err(), "{waited:?}");
    assert!(f.state.orchestrator.registry().all().is_empty());
    drop(foreign);
    f.end().await;
}

// A run that goes on after an update is not synced first; its copy is from a version that let the user's
// global ignore list hide what members write. It gets its own list before anybody works, or nobody does.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_on_an_old_copy_works_with_the_copys_own_ignore_list() {
    let f = Fixture::new("dlv3-resumed").await;
    let (file, lock) = (f.mirror.join(".git/agentoffice-no-ignores"), f.mirror.join(".git/config.lock"));
    git(&f.mirror, &["config", "--local", "--unset", "core.excludesFile"]).await;
    std::fs::remove_file(&file).unwrap();
    // With a record of its own a run is a resumed one: it is not synced.
    let record = json!({"sessionId": f.session.clone(), "phase": "INTERRUPTED"});
    f.state.db.call(move |conn| crate::orchestrator::runs::save_run(conn, "run_resumed", &record)).await.unwrap();
    let resume = || DispatchOptions { run_id: "run_resumed".into(), recovery: Some((None, vec![])), ..Default::default() };
    std::fs::write(&lock, "").unwrap();
    let refused = dispatch(&f.state, &f.session, &[task()], "改说明", resume()).await.unwrap_err();
    assert!(refused.contains("忽略清单") && refused.contains("没有开始"), "{refused}");
    assert!(refused.contains("config.lock") && refused.contains("删掉这个锁文件") && !refused.contains("请重试"), "{refused}");
    let refused = work::approve_now(&f.state, &f.user.to_string_lossy()).await.map(|_| ()).unwrap_err();
    assert!(refused.contains("config.lock") && refused.contains("删掉这个锁文件") && !refused.contains("请重试"), "{refused}");
    assert!(f.state.orchestrator.registry().all().is_empty());
    std::fs::remove_file(&lock).unwrap();
    // How far this made-up run gets does not matter here: the copy is right before any member starts.
    let _ = dispatch(&f.state, &f.session, &[task()], "改说明", resume()).await;
    let set = git(&f.mirror, &["config", "--local", "--get-all", "core.excludesFile"]).await;
    assert_eq!((std::path::PathBuf::from(set), std::fs::read(&file).unwrap()), (file, vec![]));
    f.end().await;
}

// The settings are right and lead git to our own files, but somebody wrote rules into them.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_is_not_synced_starts_with_empty_lists() {
    let f = Fixture::new("dlv3-mark").await;
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let files = ["agentoffice-no-ignores", "agentoffice-no-attributes"].map(|name| f.mirror.join(".git").join(name));
    for file in &files {
        std::fs::write(file, "*.log merge=ours\n").unwrap();
    }
    drop(work::mark(&f.state, &project, "run_marked").await.unwrap());
    for file in &files {
        assert_eq!(std::fs::read_to_string(file).unwrap(), "", "{}", file.display());
    }
    f.end().await;
}

// ---- the next stage ----

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_that_only_looks_like_a_sync_stops_the_next_stage() {
    let f = Fixture::new("l4b-forged").await;
    let delivered = f.head().await;
    f.card("plan_next", json!({"previousStageSha": delivered})).await;
    // The same author and message as a real one, with a real one before it.
    std::fs::write(f.user.join("别的.txt"), "同步过的\n").unwrap();
    drop(work::approve_now(&f.state, &f.user.to_string_lossy()).await.unwrap());
    let real = f.head().await;
    // `--author`: GIT_AUTHOR_* of the environment (CI sets it) wins over `user.name`.
    let author = "--author=AgentOffice <agentoffice@localhost.invalid>";
    let forge = [&FIXED[..], &["commit", "-q", "--allow-empty", author, "-m", "同步本地文件夹"]].concat();
    git(&f.mirror, &forge).await;
    let forged = f.head().await;
    let look = ["log", "-2", "--format=%an <%ae> %s"];
    let lines = git(&f.mirror, &look).await;
    assert!(lines.lines().all(|l| l == "AgentOffice <agentoffice@localhost.invalid> 同步本地文件夹"), "{lines}");
    // A sync that finds nothing to do ends at that commit, which does not make it a sync.
    drop(work::approve_now(&f.state, &f.user.to_string_lossy()).await.unwrap());
    assert_eq!(f.head().await, forged);
    for (previous, answer) in [(&delivered, false), (&real, false), (&forged, true), (&"HEAD".to_string(), false)] {
        let hold = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
        assert_eq!(hold.continues(&f.state, previous).await.unwrap(), answer, "{previous}");
    }
    let refused = f.approve("plan_next").await.unwrap_err();
    assert!(refused.contains("请重新规划"), "{refused}");
    assert_eq!(f.plan("plan_next").await["status"], "PENDING");
    // A commit that is not in `main` at all.
    git(&f.mirror, &["reset", "-q", "--hard", &delivered]).await;
    let hold = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    assert!(!hold.continues(&f.state, &real).await.unwrap());
    drop(hold);
    f.end().await;
}

// ---- a refused mention ----

async fn mentioned(f: &Fixture) -> (Result<(), String>, Value) {
    mentioned_with(f, None).await
}

async fn mentioned_with(f: &Fixture, skill_name: Option<&str>) -> (Result<(), String>, Value) {
    let sid = f.session.clone();
    let session = f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let agents = f.state.cli_store.read().unwrap().clone();
    let request = intent::Request {
        content: "改说明",
        skill_name,
        target_agent_id: Some("codex"),
        thinking_mode: None,
        disable_prerequisites: true,
        attachment_count: 0,
    };
    let directive = intent::parse(&request, &agents);
    let assessment = Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] };
    let got = mention::dispatch(&f.state, &session, &directive, &assessment, vec![], "m_user").await;
    let sid = f.session.clone();
    let now = f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    (got, json!([now["planStatus"], now["progress"]]))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_mention_leaves_the_session_as_it_was() {
    let f = Fixture::new("l4b-mention").await;
    let id = project(&f).await.id;
    let set = |status: &'static str, progress: i64| {
        let sid = f.session.clone();
        f.state.db.call(move |conn| {
            Ok(conn
                .execute("UPDATE sessions SET plan_status = ?2, progress = ?3 WHERE id = ?1", rusqlite::params![sid, status, progress])?)
        })
    };
    // Another process has a run on the folder.
    let working = lock::run(&f.data, &id, "run_elsewhere").unwrap().unwrap();
    for (status, progress) in [("COMPLETED", 100), ("IDLE", 0)] {
        set(status, progress).await.unwrap();
        let (got, now) = mentioned(&f).await;
        assert!(got.unwrap_err().contains("还有一轮任务没结束"));
        assert_eq!(now, json!([status, progress]));
    }
    drop(working);
    let (got, now) = mentioned(&f).await;
    assert_eq!((got, now), (Ok(()), json!(["EXECUTING", 0])));
    // Its own run works: a second mention is refused and the session stays busy.
    let (got, now) = mentioned(&f).await;
    assert!(got.is_err());
    assert_eq!(now[0], "EXECUTING");
    f.end().await;
}

/// Refused before there is a run, in a project that is no local folder: nobody works, and the session does not say so.
/// It does not go back to a planning or a run either that is over by now.
#[tokio::test(flavor = "multi_thread")]
async fn a_mention_refused_in_a_git_project_leaves_nobody_working() {
    let f = Fixture::new("lf2-mention-git").await;
    let repo = crate::util::test_dir("lf2-mention-repo");
    git(&repo, &["init", "-q", "-b", "main"]).await;
    for (before, after) in [
        ("COMPLETED", "COMPLETED"),
        ("AWAITING_PLAN_APPROVAL", "AWAITING_PLAN_APPROVAL"),
        ("AWAITING_TURN_START", "AWAITING_TURN_START"),
        ("PLANNING", "IDLE"),
        ("EXECUTING", "IDLE"),
    ] {
        let (sid, path) = (f.session.clone(), repo.to_string_lossy().into_owned());
        let sql = "UPDATE sessions SET workspace_path = ?2, plan_status = ?3 WHERE id = ?1";
        f.state.db.call(move |conn| Ok(conn.execute(sql, [&sid, &path, before])?)).await.unwrap();
        let (got, now) = mentioned_with(&f, Some("没有这个技能")).await;
        assert_eq!((got, &now[0]), (Err("技能不可用，已停止本次点名。".into()), &json!(after)), "{before}");
    }
    f.end().await;
}

// ---- planning ----

#[tokio::test(flavor = "multi_thread")]
async fn a_planning_reads_the_copy_and_says_when_it_is_old() {
    let f = Fixture::new("l4b-planning").await;
    std::fs::write(f.user.join(".env"), "KEY=1").unwrap();
    std::fs::write(f.user.join("说明.txt"), "规划前改的\n").unwrap();
    let before = files(&f.user);
    let folder = f.user.to_string_lossy().into_owned();
    {
        let planning = work::planning(&f.state, &folder).await.unwrap();
        assert_eq!((PathBuf::from(&planning.folder), planning.note), (f.mirror.clone(), None));
        assert_eq!(std::fs::read(f.mirror.join("说明.txt")).unwrap(), "规划前改的\n".as_bytes());
        assert!(!f.mirror.join(".env").exists());
        assert_eq!(crate::code_index::readable_root(&f.state, &folder).await.unwrap().0, f.mirror.to_string_lossy());
    }

    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let head = f.head().await;
    std::fs::write(f.user.join("说明.txt"), "干活时改的\n").unwrap();
    let planning = work::planning(&f.state, &folder).await.unwrap();
    assert_eq!(PathBuf::from(&planning.folder), f.mirror);
    let note = planning.note.unwrap();
    assert!(note.contains("程序里保存的那一份") && note.contains("还有一轮任务没结束"), "{note}");
    assert_eq!(f.head().await, head);

    std::fs::write(f.user.join("说明.txt"), "规划前改的\n").unwrap();
    let names = |all: &[(PathBuf, Vec<u8>, std::time::SystemTime)]| all.iter().map(|(p, b, _)| (p.clone(), b.clone())).collect::<Vec<_>>();
    assert_eq!(names(&files(&f.user)), names(&before));

    // Not imported yet: nothing is read, least of all the folder itself.
    let id = project(&f).await.id;
    f.state.db.call(move |conn| Ok(registry::set_status(conn, &id, registry::Status::Copying, "")?)).await.unwrap();
    assert!(work::planning(&f.state, &folder).await.is_err());
    assert!(work::reading_folder(&f.state, &folder).await.is_err());
    // Any other folder is read where it is.
    let plain = f.data.to_string_lossy().into_owned();
    assert_eq!(work::planning(&f.state, &plain).await.unwrap().folder, plain);
    f.end().await;
}

// The code tools an orchestrator's MCP server offers read the copy too (L4b acceptance, advice 1).
#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_code_tools_read_the_copy() {
    let f = Fixture::new("l6-mcp").await;
    let folder = f.user.to_string_lossy().into_owned();
    std::fs::write(f.user.join("kept.ts"), "export function inTheCopy() { return 1; }\n").unwrap();
    work::planning(&f.state, &folder).await.unwrap();
    std::fs::write(f.user.join("later.ts"), "export function onlyInTheFolder() { return 2; }\n").unwrap();
    let sid = f.session.clone();
    f.state
        .db
        .call(move |conn| {
            for tool in ["get_repo_map", "find_symbol", "read_symbol_body"] {
                let id = format!("mcp:{tool}");
                let all = super::plugins::catalog(conn, &sid, &[])?.unwrap();
                let item = all["items"].as_array().unwrap().iter().find(|i| i["id"] == json!(id)).unwrap();
                let grant = json!({"id": id, "enabled": true, "revision": item["revision"], "confirmed": true});
                super::plugins::change(conn, &sid, &grant, &[])?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let call = async |tool: &str, mut args: Value| {
        args["session_id"] = json!(f.session);
        crate::mcp::tools::call(&f.state, tool, args).await.map(|v| v.to_string()).unwrap_or_else(|e| e.message)
    };
    let map = call("get_repo_map", json!({})).await;
    assert!(map.contains("kept.ts") && !map.contains("later.ts"), "{map}");
    let found = call("find_symbol", json!({"query": "onlyInTheFolder"})).await;
    assert!(!found.contains("later.ts"), "{found}");
    assert!(call("read_symbol_body", json!({"file_path": "kept.ts"})).await.contains("inTheCopy"));
    let body = call("read_symbol_body", json!({"file_path": "later.ts"})).await;
    assert!(!body.contains("return 2"), "{body}");
    f.end().await;
}
