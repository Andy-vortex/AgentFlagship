//! Tests of `worker.rs`, kept in their own file for the module size budget.

use super::*;

#[test]
fn timeout_wins_over_zero_exit_code_for_call_status() {
    // Security audit #19: timed_out with exit code 0 must be "failed", never "completed".
    assert_eq!(call_status(false, &Exit { code: Some(0), timed_out: true, started: true }), "failed");
    assert_eq!(call_status(false, &Exit { code: Some(0), timed_out: false, started: true }), "completed");
    assert_eq!(call_status(false, &Exit { code: Some(1), timed_out: false, started: true }), "failed");
    assert_eq!(call_status(true, &Exit { code: Some(0), timed_out: true, started: true }), "interrupted");
    assert_eq!(call_status(true, &Exit { code: Some(0), timed_out: false, started: true }), "interrupted");
}

#[tokio::test]
async fn shutdown_window_abandoned_worker_leaves_record_for_abandon_all() {
    // K5-R2 #1(a): shutdown has started (`shutting_down() == true`) while `abandon_all` has
    // not yet run, and the worker returns `pty_exit.abandoned == true`. The worker must leave
    // the active record intact so `abandon_all` quarantines the worktree once with
    // `Kind::Shutdown`.
    let (dir, state) = exit_confirm::test_state("worker-shutdown-before-abandon-all");
    let wt = dir.join("worktrees").join("s1").join("t-shutdown-a");
    std::fs::create_dir_all(&wt).unwrap();
    let tid = format!("t-shutdown-a-{}", util::uuid_prefix(8));
    let target = Target {
        path: wt.clone(),
        workspace_path: dir.to_path_buf(),
        branch_name: Some("agentoffice/t-shutdown-a".into()),
        thread_id: Some(tid.clone()),
    };
    let confirm_gen = exit_confirm::register(&state, &tid, target.clone(), None);
    assert!(exit_confirm::mark_unconfirmed(&state, &tid, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[4321], None).is_some());

    state.orchestrator.shut_down();
    assert!(state.orchestrator.shutting_down());
    assert!(!exit_confirm::is_shutdown_abandoned(&state));

    let pty_exit = crate::pty::PtyExit { abandoned: true, survivors: vec![4321], ..Default::default() };
    let (code, abandoned_info) = finish_exit_confirmation(&state, &tid, confirm_gen, &target, &pty_exit).await;
    assert_eq!(code, None);
    assert!(abandoned_info.is_none());

    let worktrees = Worktrees::new(&state.data_dir);
    assert!(!worktrees.is_quarantined(&wt).await, "worker must defer quarantine to abandon_all during shutdown");

    exit_confirm::abandon_all(&state).await;
    let entries = worktrees.quarantine_list().list().await;
    assert_eq!(entries.len(), 1, "abandon_all must quarantine the worktree exactly once");
    assert_eq!(entries[0].kind(), Some("shutdown"));

    let _ = worktrees.quarantine_list().remove(&wt).await;
    exit_confirm::clear_for_test(&state);
}

#[tokio::test]
async fn abandoned_worker_returning_after_abandon_all_is_noop() {
    // K5-R2 #1(b): `abandon_all` has already drained the active record and quarantined the
    // worktree before the worker returns `pty_exit.abandoned == true`. The worker side must
    // do nothing: no duplicate quarantine, no overwrite, and no error.
    let (dir, state) = exit_confirm::test_state("worker-shutdown-after-abandon-all");
    let wt = dir.join("worktrees").join("s1").join("t-shutdown-b");
    std::fs::create_dir_all(&wt).unwrap();
    let tid = format!("t-shutdown-b-{}", util::uuid_prefix(8));
    let target = Target {
        path: wt.clone(),
        workspace_path: dir.to_path_buf(),
        branch_name: Some("agentoffice/t-shutdown-b".into()),
        thread_id: Some(tid.clone()),
    };
    let confirm_gen = exit_confirm::register(&state, &tid, target.clone(), None);
    assert!(exit_confirm::mark_unconfirmed(&state, &tid, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[5432], None).is_some());

    state.orchestrator.shut_down();
    exit_confirm::abandon_all(&state).await;

    let worktrees = Worktrees::new(&state.data_dir);
    let before = worktrees.quarantine_list().list().await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].kind(), Some("shutdown"));

    let pty_exit = crate::pty::PtyExit { abandoned: true, survivors: vec![5432], ..Default::default() };
    let (code, abandoned_info) = finish_exit_confirmation(&state, &tid, confirm_gen, &target, &pty_exit).await;
    assert_eq!(code, None);
    assert!(abandoned_info.is_none());

    let after = worktrees.quarantine_list().list().await;
    assert_eq!(after, before, "worker returning after abandon_all must not duplicate or overwrite quarantine");

    let _ = worktrees.quarantine_list().remove(&wt).await;
    exit_confirm::clear_for_test(&state);
}

async fn init_test_repo(tag: &str) -> util::TestDir {
    static SEED: util::seed::Seed = util::seed::Seed::new();
    let dir = util::test_dir(tag);
    let make = async |dir: &std::path::Path| {
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let out = crate::worktree::git_limited(dir, &args, Duration::from_secs(10)).await;
            assert!(out.ok, "git {args:?} failed: {out:?}");
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let out = crate::worktree::git_limited(dir, &["add", "."], Duration::from_secs(10)).await;
        assert!(out.ok, "git add failed: {out:?}");
        let out = crate::worktree::git_limited(dir, &["commit", "-qm", "init"], Duration::from_secs(10)).await;
        assert!(out.ok, "git commit failed: {out:?}");
    };
    SEED.copy_to(&dir, make).await;
    dir
}

pub(super) async fn setup_lifecycle_fixture(tag: &str) -> (util::TestDir, util::TestDir, Shared, RunRef, Job, String, String) {
    setup_lifecycle_fixture_with_pty(tag, crate::pty::PtyManager::new).await
}

async fn setup_lifecycle_fixture_with_pty(
    tag: &str,
    make: impl FnOnce(crate::pty::PtyEvents) -> crate::pty::PtyManager,
) -> (util::TestDir, util::TestDir, Shared, RunRef, Job, String, String) {
    let ws = init_test_repo(&format!("{tag}-ws")).await;
    let (data_dir, state) = exit_confirm::test_state_with_pty(&format!("{tag}-data"), make);
    worktree_quarantine::bind_database(&state);
    let run_id = format!("run-{}", util::uuid_prefix(8));
    let tid = format!("t-{}", util::uuid_prefix(8));
    let integration = super::super::git_run::RunIntegration::open(&ws, &run_id).await.unwrap();
    let base = integration.source_ref().await;
    let ws_str = ws.to_string_lossy().into_owned();
    let (tid_db, ws_db) = (tid.clone(), ws_str.clone());
    let sid = state
        .db
        .call(move |conn| {
            let session = repo::create_session(
                conn,
                repo::NewSession {
                    title: Some("s".into()),
                    workspace_path: Some(ws_db.clone()),
                    supervisor_agent_id: Some("claude".into()),
                    require_plan_approval: None,
                },
                &ws_db,
                "claude",
            )?;
            let sid = session["id"].as_str().unwrap().to_string();
            super::super::runs::create_thread(
                conn,
                &json!({
                    "id": tid_db,
                    "sessionId": sid,
                    "agentId": "codex",
                    "agentName": "Codex CLI",
                    "title": "task-1",
                    "status": "DISPATCHING",
                    "attempt": 1,
                    "maxAttempts": 2,
                }),
            )?;
            Ok(sid)
        })
        .await
        .unwrap();
    let (_abort_tx, abort_rx) = watch::channel(false);
    let run = super::super::managed::Run {
        run_id: run_id.clone(),
        session_id: sid.clone(),
        user_goal: "goal".into(),
        thread_ids: vec![tid.clone()],
        feedback_emitted: false,
        workspace: ws_str.clone(),
        workspace_key: ws_str,
        policy: json!({}),
        supervisor_id: "claude".into(),
        tasks: vec![json!({"id": "task1", "role": "implement", "title": "task-1", "writeScope": ["b.txt"]})],
        threads: vec![("task1".into(), tid.clone())],
        states: std::collections::HashMap::from([("task1".into(), super::super::managed::TaskState::Running)]),
        commits: std::collections::HashMap::new(),
        locks: serde_json::Map::new(),
        levels: std::collections::HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: serde_json::Map::new(),
        integration: Some(Arc::new(integration)),
        allow_auto_publish: false,
        abort: abort_rx,
        candidate_sha: base.clone(),
        disable_prerequisites: true,
        stops: Arc::default(),
        not_begun: None,
        unstarted: vec![],
    };
    {
        let (rid, snap) = (run_id.clone(), run.snapshot("RUNNING", None));
        state.db.call(move |conn| super::super::runs::save_run(conn, &rid, &snap).map(|_| ())).await.unwrap();
    }
    let run_ref = Arc::new(tokio::sync::Mutex::new(run));
    let job = Job {
        thread_id: tid.clone(),
        task: json!({"id": "task1", "role": "implement", "title": "task-1", "writeScope": ["b.txt"]}),
        agent: json!({"id": "codex", "kind": "cli", "displayName": "Codex CLI", "modelId": "gpt-5"}),
        pinned: super::super::lineup::Pinned::for_test(json!({"agentId": "codex", "modelId": "gpt-5", "targetKind": "cli"})),
        base,
        level: Level::Low,
    };
    (ws, data_dir, state, run_ref, job, run_id, tid)
}

/// FX5-R #1: an already-`Unconfirmed` worker whose lifecycle is skipped by shutdown/settle and
/// wakes up AFTER `abandon_all` and `db.close()` must not make any DB calls, emit any thread
/// updates/events, or clean up its quarantined worktree.
#[tokio::test]
async fn abandoned_lifecycle_waking_after_db_close_does_not_touch_db_or_emit_updates() {
    let (_ws, _data_dir, state, run_ref, job, _run_id, tid) = setup_lifecycle_fixture("worker-late-wake").await;
    let (done_tx, done_rx) = watch::channel::<Option<Arc<crate::pty::PtyExit>>>(None);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<std::path::PathBuf>();
    let (finished_tx, finished_rx) = tokio::sync::oneshot::channel::<()>();
    let last_kill_sent = Arc::new(AtomicBool::new(false));

    let ready_tx = Arc::new(StdMutex::new(Some(ready_tx)));
    let done_rx_slot = Arc::new(StdMutex::new(Some(done_rx)));
    let last_kill_clone = last_kill_sent.clone();
    let st_task = state.clone();
    let run_task = run_ref.clone();
    let handle = tokio::spawn(async move {
        lifecycle_with(&st_task, run_task, job, move |state, _rt, job, thread, ctx, _timeout_s, _prompt| {
            let ready_tx = ready_tx.clone();
            let done_rx_slot = done_rx_slot.clone();
            let last_kill_clone = last_kill_clone.clone();
            async move {
                // Record prompt usage so `usage::attempt_finished` would write telemetry if not guarded.
                super::super::usage::worker_prompt(&state, &job, &thread, "hello prompt").await;
                let target = Target {
                    path: ctx.execution_path.clone(),
                    workspace_path: ctx.workspace_path.clone(),
                    branch_name: ctx.branch_name.clone(),
                    thread_id: Some(job.thread_id.clone()),
                };
                let mut rx = done_rx_slot.lock().unwrap().take().unwrap();
                let confirm_gen =
                    exit_confirm::register_pending_for_test(&state, &job.thread_id, target.clone(), rx.clone(), last_kill_clone);
                assert!(
                    exit_confirm::mark_unconfirmed(&state, &job.thread_id, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[33373], None)
                        .is_some()
                );
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(ctx.execution_path.clone());
                }
                let pty_exit = loop {
                    if let Some(exit) = rx.borrow().clone() {
                        break exit;
                    }
                    if rx.changed().await.is_err() {
                        break Arc::new(crate::pty::PtyExit { abandoned: true, survivors: vec![33373], ..Default::default() });
                    }
                };
                let (code, abandoned) = finish_exit_confirmation(&state, &job.thread_id, confirm_gen, &target, &pty_exit).await;
                RunOutcome {
                    exit: Exit { code, timed_out: false, started: true },
                    abandoned,
                    setup_failed: None,
                    prompt_chars: 0,
                    too_long: None,
                }
            }
        })
        .await;
        let _ = finished_tx.send(());
    });
    state.orchestrator.registry().track_thread(tid.clone(), handle);

    let wt_path = ready_rx.await.unwrap();
    assert!(wt_path.exists());

    // Shutdown sequence: already-unconfirmed worker is skipped by shut_down & settle,
    // abandoned by abandon_all, then DB closes before the lifecycle wakes up.
    let budget = crate::shutdown::ShutdownBudget::start();
    state.orchestrator.shut_down();
    let lifecycles = super::super::control::shut_down_with_budget(&state, budget).await;
    super::super::control::settle_with_budget(&state, lifecycles, budget).await;
    exit_confirm::abandon_all_with_budget(&state, budget).await;
    assert!(last_kill_sent.load(Ordering::SeqCst));
    let closing = state.clone();
    tokio::task::spawn_blocking(move || closing.db.close()).await.unwrap();

    // Start tapping hub events and check DB closed-call count strictly AFTER db.close().
    let mut hub_rx = state.hub.tap_for_test();
    assert_eq!(state.db.closed_call_count(), 0);

    // Now wake up the skipped lifecycle task AFTER db.close().
    let _ =
        done_tx.send(Some(Arc::new(crate::pty::PtyExit { code: Some(0), abandoned: true, survivors: vec![33373], ..Default::default() })));
    tokio::time::timeout(Duration::from_secs(5), finished_rx).await.expect("lifecycle must exit promptly").unwrap();

    assert_eq!(state.db.closed_call_count(), 0, "abandoned lifecycle waking after db.close() must not call Db::call");
    let mut late_events = Vec::new();
    while let Ok(ev) = hub_rx.try_recv() {
        late_events.push(ev);
    }
    assert!(late_events.is_empty(), "abandoned lifecycle must not broadcast any events after wakeup: {late_events:?}");
    assert!(wt_path.exists(), "abandoned lifecycle must not clean up its quarantined worktree");
    exit_confirm::clear_for_test(&state);
}

/// Control test for FX5-R #1: without shutdown, normal lifecycle exit persists `exitedAt`,
/// writes usage telemetry, and broadcasts `THREAD_UPDATED`.
#[tokio::test]
async fn normal_lifecycle_exit_writes_db_telemetry_and_thread_updates() {
    let (_ws, _data_dir, state, run_ref, job, run_id, _tid) = setup_lifecycle_fixture("worker-normal-exit").await;
    let mut hub_rx = state.hub.tap_for_test();

    lifecycle_with(&state, run_ref.clone(), job, |state, _rt, job, thread, ctx, _timeout_s, _prompt| async move {
        super::super::usage::worker_prompt(&state, &job, &thread, "hello prompt").await;
        std::fs::write(ctx.execution_path.join("b.txt"), "hello\n").unwrap();
        RunOutcome {
            exit: Exit { code: Some(0), timed_out: false, started: true },
            abandoned: None,
            setup_failed: None,
            prompt_chars: 0,
            too_long: None,
        }
    })
    .await;

    let rid = run_id.clone();
    let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
    let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must be persisted");
    assert!(att["exitedAt"].as_i64().is_some(), "normal exit must persist exitedAt: {saved}");

    let telemetry_count: i64 =
        state.db.call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM task_token_telemetry", [], |r| r.get(0))?)).await.unwrap();
    assert!(telemetry_count >= 1, "normal exit must record usage telemetry");

    let mut saw_thread_updated = false;
    while let Ok(ev) = hub_rx.try_recv() {
        if ev["type"] == "THREAD_UPDATED" {
            saw_thread_updated = true;
        }
    }
    assert!(saw_thread_updated, "normal exit must emit THREAD_UPDATED");
    exit_confirm::clear_for_test(&state);
}

async fn mark_run_has_plan(state: &Shared, run_id: &str) {
    let rid = run_id.to_string();
    state
        .db
        .call(move |conn| {
            let mut snap = super::super::runs::get_run(conn, &rid)?.expect("run must exist");
            snap["planId"] = json!("plan-1");
            super::super::runs::save_run(conn, &rid, &snap).map(|_| ())
        })
        .await
        .unwrap();
}

// TS: worker-timeout.test.ts — 执行超时记为超时而不是用户终止；等进程组真实退出后才释放工位
#[tokio::test]
async fn timed_out_attempt_records_exit_code_without_checkpoint_or_abort_wording() {
    let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-timeout-attempt").await;
    mark_run_has_plan(&state, &run_id).await;

    lifecycle_with(&state, run_ref.clone(), job, |_state, _rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
        RunOutcome {
            exit: Exit { code: Some(1), timed_out: true, started: true },
            abandoned: None,
            setup_failed: None,
            prompt_chars: 0,
            too_long: None,
        }
    })
    .await;

    let rid = run_id.clone();
    let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
    let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must be persisted");
    assert!(att["exitedAt"].as_i64().is_some(), "timed-out attempt must record exitedAt: {att}");
    assert_eq!(att["exitCode"], json!(1));
    assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "timeout must not create checkpoint: {att}");

    let thread = get_thread(&state, &tid).await.expect("thread must exist");
    assert_eq!(thread["status"], json!("FAILED"));
    let summary = thread["receipt"]["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("超时"), "expected timeout wording in receipt summary: {summary}");
    assert!(!summary.contains("用户手动终止"), "timeout must not say user abort: {summary}");
    assert!(!summary.contains("未确认"), "timeout must not say unconfirmed: {summary}");
    exit_confirm::clear_for_test(&state);
}

// TS: exit-checkpoint.test.ts — 不得生成可操作断点：unknown / cancelled
#[tokio::test]
async fn unknown_and_cancelled_exits_do_not_create_actionable_checkpoint() {
    // Note: on the FAILED path `worker::attempt` persists `exitedAt`/`exitCode` before
    // computing `checkpoint`, and writes `checkpoint` into `run_ref` in memory (the DB row
    // is only rewritten later by the orchestrator or on PASSED). Assert both in-memory
    // `run_ref` attempts (what the product actually mutates here) and the DB snapshot.

    // Case 1: unknown exit status (code: None).
    {
        let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-no-cp-unknown").await;
        mark_run_has_plan(&state, &run_id).await;
        lifecycle_with(&state, run_ref.clone(), job, |_state, _rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
            RunOutcome {
                exit: Exit { code: None, timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 0,
                too_long: None,
            }
        })
        .await;
        {
            let run = run_ref.lock().await;
            let mem_attempts = run.attempts();
            let mem_att = mem_attempts.first().expect("attempt must exist in memory");
            assert!(
                mem_att.get("checkpoint").is_none() || mem_att["checkpoint"].is_null(),
                "unknown exit must not create checkpoint in memory: {mem_att}"
            );
            assert!(run.locks.is_empty(), "unknown exit must not acquire checkpoint lock: {:?}", run.locks);
        }
        let rid = run_id.clone();
        let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must exist");
        assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "unknown exit must not create checkpoint: {att}");
        let thread = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(thread["status"], json!("FAILED"));
        exit_confirm::clear_for_test(&state);
    }

    // Case 2: user-cancelled run exiting with code 17.
    {
        let (_ws, _data_dir, state, run_ref, job, run_id, tid) = setup_lifecycle_fixture("worker-no-cp-cancelled").await;
        mark_run_has_plan(&state, &run_id).await;
        lifecycle_with(&state, run_ref.clone(), job, |_state, rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
            rt.aborted_by_user.store(true, Ordering::SeqCst);
            RunOutcome {
                exit: Exit { code: Some(17), timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 0,
                too_long: None,
            }
        })
        .await;
        {
            let run = run_ref.lock().await;
            let mem_attempts = run.attempts();
            let mem_att = mem_attempts.first().expect("attempt must exist in memory");
            assert!(
                mem_att.get("checkpoint").is_none() || mem_att["checkpoint"].is_null(),
                "cancelled exit must not create checkpoint in memory: {mem_att}"
            );
            assert!(run.locks.is_empty(), "cancelled exit must not acquire checkpoint lock: {:?}", run.locks);
        }
        let rid = run_id.clone();
        let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
        let att = saved["attempts"].as_array().and_then(|a| a.first()).expect("attempt must exist");
        assert!(att.get("checkpoint").is_none() || att["checkpoint"].is_null(), "cancelled exit must not create checkpoint: {att}");
        let thread = get_thread(&state, &tid).await.expect("thread must exist");
        assert_eq!(thread["status"], json!("FAILED"));
        exit_confirm::clear_for_test(&state);
    }
}

// A crashed member keeps its task: the kernel ties the two together for the resume. That is no choice
// of the user's, so how the task came to the member stays what the run's record says.
#[tokio::test]
async fn a_task_tied_to_its_member_after_a_crash_keeps_how_it_came_to_them() {
    let (_ws, _data_dir, state, run_ref, job, run_id, _tid) = setup_lifecycle_fixture("worker-crash-way").await;
    mark_run_has_plan(&state, &run_id).await;
    let ways = json!({ "task1": "auto", "task2": "mention" });
    let (rid, stamp) = (run_id.clone(), ways.clone());
    let stamped = move |conn: &mut rusqlite::Connection| {
        let mut record = super::super::runs::get_run(conn, &rid)?.expect("run must exist");
        record["taskWays"] = stamp;
        super::super::runs::save_run(conn, &rid, &record).map(|_| ())
    };
    state.db.call(stamped).await.unwrap();

    lifecycle_with(&state, run_ref.clone(), job, |_state, _rt, _job, _thread, _ctx, _timeout_s, _prompt| async move {
        RunOutcome {
            exit: Exit { code: Some(17), timed_out: false, started: true },
            abandoned: None,
            setup_failed: None,
            prompt_chars: 0,
            too_long: None,
        }
    })
    .await;
    super::super::managed::persist(&state, &*run_ref.lock().await, "INTERRUPTED", None).await.unwrap();

    let rid = run_id.clone();
    let saved = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
    assert_eq!(saved["lockedAgentIds"], json!({ "task1": "codex" }), "the crash must tie the task to its member: {saved}");
    assert_eq!(saved["attempts"][0]["checkpoint"]["kind"], "cli-exit", "{saved}");
    assert_eq!(saved["taskWays"], ways);
    exit_confirm::clear_for_test(&state);
}

// TS: exit-confirm.test.ts — 退出未确认期间不释放工位、不清理、不返工；确认结束后照常返工
#[tokio::test]
async fn unconfirmed_exit_holds_slot_and_worktree_then_reworks_in_same_dir_after_confirm() {
    let (_ws, data_dir, state, run_ref, mut job, run_id, tid) = setup_lifecycle_fixture("worker-unconf-rework").await;

    // Build a minimal real CLI shim so attempt 1 runs through the real product `execute(...)`
    // (real PTY, real `exit_confirm::register`, real product confirmation observer task).
    let release_flag = data_dir.join("release-attempt-1.flag");
    let script = data_dir.join("fake-cli.js");
    std::fs::write(
        &script,
        format!(
            "const fs = require('fs');\n\
                 const flag = {};\n\
                 const t = setInterval(() => {{ if (fs.existsSync(flag)) {{ clearInterval(t); process.exit(0); }} }}, 25);\n\
                 setTimeout(() => {{ clearInterval(t); process.exit(2); }}, 45000);\n",
            serde_json::to_string(&release_flag.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();

    #[cfg(windows)]
    let cli_path = {
        let shim = data_dir.join("fake-cli.cmd");
        let content = "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\fake-cli.js\" %*\r\n";
        std::fs::write(&shim, content).unwrap();
        shim
    };
    #[cfg(unix)]
    let cli_path = {
        use std::os::unix::fs::PermissionsExt;
        let bin = data_dir.join("fake-cli");
        std::fs::write(&bin, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    };

    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(cli_path.to_string_lossy());

    let call_dirs: Arc<StdMutex<Vec<std::path::PathBuf>>> = Arc::default();
    let call_dirs_clone = call_dirs.clone();
    let st_task = state.clone();
    let run_task = run_ref.clone();
    let handle = tokio::spawn(async move {
        lifecycle_with(&st_task, run_task, job, move |state, rt, job, thread, ctx, timeout_s, prompt_input| {
            let call_dirs_clone = call_dirs_clone.clone();
            async move {
                let attempt_no = thread["attempt"].as_i64().unwrap_or(1);
                call_dirs_clone.lock().unwrap().push(ctx.execution_path.clone());
                if attempt_no == 1 {
                    // Run the real product `execute` so the product observer handles
                    // `Confirmation::Unconfirmed` and `finish_exit_confirmation` confirms exit.
                    execute(&state, &rt, &job, &thread, &ctx, timeout_s, &prompt_input).await
                } else {
                    std::fs::write(ctx.execution_path.join("b.txt"), "reworked\n").unwrap();
                    RunOutcome {
                        exit: Exit { code: Some(0), timed_out: false, started: true },
                        abandoned: None,
                        setup_failed: None,
                        prompt_chars: 0,
                        too_long: None,
                    }
                }
            }
        })
        .await;
    });

    // Wait until attempt 1's real PTY is running in `state.pty`.
    let pty_ready = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if state.pty.has(&tid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    assert!(pty_ready.is_ok(), "attempt 1 real PTY did not start in time");

    // Give the product observer task a brief moment to complete its initial check and wait on
    // `confirm_rx.changed()`, then inject `Confirmation::Unconfirmed` through the real PTY's
    // confirmation channel.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        state.pty.set_confirmation_for_test(
            &tid,
            Confirmation::Unconfirmed { since_ms: util::now_ms(), reason: crate::pty::EXIT_UNCONFIRMED.into(), pids: vec![44556] },
        ),
        "PTY must still be active when injecting Unconfirmed"
    );

    // Wait for the product observer to persist `latestLine` containing 退出未确认 and PID.
    let saw_unconfirmed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(th) = get_thread(&state, &tid).await {
                let line = th["latestLine"].as_str().unwrap_or_default();
                if line.contains("退出未确认") && line.contains("44556") {
                    return th;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("product observer must update latestLine with 退出未确认 and PID");

    // While unconfirmed: thread stays RUNNING, latestLine mentions 退出未确认 and PID, attempt
    // has no exitedAt, worktree exists, and no 2nd dispatch starts.
    assert_eq!(saw_unconfirmed["status"], json!("RUNNING"));
    assert!(exit_confirm::is_unconfirmed(&state, &tid), "product observer must mark thread unconfirmed");
    let first_dir = call_dirs.lock().unwrap().first().expect("attempt 1 dir must be recorded").clone();
    assert!(first_dir.exists(), "worktree must remain while unconfirmed");
    assert_eq!(call_dirs.lock().unwrap().len(), 1, "must not start rework while unconfirmed");
    let rid = run_id.clone();
    let saved_mid = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
    let att_mid = saved_mid["attempts"].as_array().and_then(|a| a.first()).unwrap();
    assert!(att_mid.get("exitedAt").is_none() || att_mid["exitedAt"].is_null(), "unconfirmed attempt must not have exitedAt: {att_mid}");

    // Release the real CLI process (exits with code 0 and nothing delivered -> confirmed ->
    // NEEDS_REWORK -> attempt 2; a non-zero exit is a crash, which is never retried).
    // Under heavy `-j 8` suite load on Windows, the post-release path runs ~12 serial `git.exe`
    // subprocesses (diff, worktree cleanup, rework prepare, diff, stage, cleanup) plus ConPTY
    // teardown. Measured under a concurrent full-suite run: up to ~55 s after the release
    // (about 5 s on an idle machine), so the limit is roughly twice that.
    std::fs::write(&release_flag, "go\n").unwrap();
    tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish").unwrap();

    let dirs = call_dirs.lock().unwrap().clone();
    assert_eq!(dirs.len(), 2, "must rework once confirmed");
    assert_eq!(dirs[1], dirs[0], "rework must reuse the same worktree directory when not quarantined");
    let rid2 = run_id.clone();
    let saved_end = state.db.call(move |conn| super::super::runs::get_run(conn, &rid2)).await.unwrap().unwrap();
    let attempts = saved_end["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[0]["exitedAt"].as_i64().is_some(), "attempt 1 must have exitedAt after confirm");
    let th_end = get_thread(&state, &tid).await.unwrap();
    assert_eq!(th_end["attempt"], json!(2));
    assert_eq!(th_end["status"], json!("DONE"));
    exit_confirm::clear_for_test(&state);
}

// TS: exit-confirm.test.ts — 等待 60 秒后仍未确认：隔离工作树、记失败，不清理也不返工
// TS 文案是“仍有进程存活（PID n），工作树已隔离”，Rust 文案不同，计划方 12-20 裁定保留。
#[tokio::test]
async fn abandoned_unconfirmed_exit_quarantines_worktree_and_fails_without_rework() {
    let (_ws, _data_dir, state, run_ref, job, _run_id, tid) = setup_lifecycle_fixture("worker-abandoned-quarantine").await;
    let seen_dirs: Arc<StdMutex<Vec<std::path::PathBuf>>> = Arc::default();
    let seen_dirs_clone = seen_dirs.clone();
    let last_kill_sent = Arc::new(AtomicBool::new(false));
    let (_done_tx, done_rx) = watch::channel::<Option<Arc<crate::pty::PtyExit>>>(None);

    lifecycle_with(&state, run_ref.clone(), job, move |state, _rt, job, _thread, ctx, _timeout_s, _prompt| {
        let seen_dirs_clone = seen_dirs_clone.clone();
        let done_rx = done_rx.clone();
        let last_kill_sent = last_kill_sent.clone();
        async move {
            seen_dirs_clone.lock().unwrap().push(ctx.execution_path.clone());
            let target = Target {
                path: ctx.execution_path.clone(),
                workspace_path: ctx.workspace_path.clone(),
                branch_name: ctx.branch_name.clone(),
                thread_id: Some(job.thread_id.clone()),
            };
            let confirm_gen = exit_confirm::register_pending_for_test(&state, &job.thread_id, target.clone(), done_rx, last_kill_sent);
            assert!(
                exit_confirm::mark_unconfirmed(&state, &job.thread_id, confirm_gen, 1000, crate::pty::EXIT_UNCONFIRMED, &[55667], None,)
                    .is_some()
            );
            let pty_exit = crate::pty::PtyExit { code: Some(0), abandoned: true, survivors: vec![55667], ..Default::default() };
            let (code, abandoned) = finish_exit_confirmation(&state, &job.thread_id, confirm_gen, &target, &pty_exit).await;
            RunOutcome {
                exit: Exit { code, timed_out: false, started: true },
                abandoned,
                setup_failed: None,
                prompt_chars: 0,
                too_long: None,
            }
        }
    })
    .await;

    let dirs = seen_dirs.lock().unwrap().clone();
    assert_eq!(dirs.len(), 1, "abandoned unconfirmed attempt must not trigger rework");
    assert!(dirs[0].exists(), "quarantined worktree directory must not be cleaned up");

    let worktrees = Worktrees::new(&state.data_dir);
    assert!(worktrees.is_quarantined(&dirs[0]).await, "abandoned worktree must be recorded in quarantine list");

    let thread = get_thread(&state, &tid).await.expect("thread must exist");
    assert_eq!(thread["status"], json!("FAILED"));
    assert_eq!(thread["attempt"], json!(1));
    let summary = thread["receipt"]["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("退出未确认，工作区已隔离") && summary.contains("55667"), "unexpected abandoned receipt summary: {summary}");
    assert_eq!(thread["receipt"]["quarantine"]["pids"], json!([55667]));
    assert!(thread["receipt"]["quarantine"]["path"].as_str().is_some_and(|p| !p.is_empty()));

    let mut overlaid = thread.clone();
    exit_confirm::overlay_thread(&state, &mut overlaid);
    assert_eq!(overlaid["exitConfirmation"]["state"], json!("abandoned"));
    let ov_reason = overlaid["exitConfirmation"]["reason"].as_str().unwrap_or_default();
    assert!(
        ov_reason.contains("退出未确认，工作区已隔离") && ov_reason.contains("55667"),
        "unexpected abandoned overlay reason: {ov_reason}"
    );

    let _ = worktrees.quarantine_list().remove(&dirs[0]).await;
    exit_confirm::clear_for_test(&state);
}

struct WorkerTestSurvivor(std::process::Child);

impl WorkerTestSurvivor {
    fn spawn() -> WorkerTestSurvivor {
        let mut cmd = std::process::Command::new("node");
        cmd.args(["-e", "setInterval(()=>{},1e9)"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(contain::windows::CREATE_NO_WINDOW);
        }
        WorkerTestSurvivor(cmd.spawn().expect("spawn survivor node process"))
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for WorkerTestSurvivor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn write_rework_cli_fixture(dir: &std::path::Path, calls_file: &std::path::Path) -> std::path::PathBuf {
    write_cli_fixture(
        dir,
        &format!(
            "const fs = require('fs');\n\
                 const callsFile = {};\n\
                 fs.appendFileSync(callsFile, process.cwd() + '\\n');\n\
                 const lines = fs.readFileSync(callsFile, 'utf8').trim().split('\\n').filter(Boolean);\n\
                 if (lines.length >= 2) {{\n\
                   fs.writeFileSync('b.txt', 'reworked\\n');\n\
                   console.log('Created b.txt');\n\
                 }} else {{\n\
                   console.log('Nothing written yet.');\n\
                 }}\n\
                 process.exit(0);\n",
            serde_json::to_string(&calls_file.to_string_lossy()).unwrap()
        ),
    )
}

/// A CLI that is this script.
fn write_cli_fixture(dir: &std::path::Path, text: &str) -> std::path::PathBuf {
    let script = dir.join("rework-cli.js");
    std::fs::write(&script, text).unwrap();

    #[cfg(windows)]
    {
        let shim = dir.join("rework-cli.cmd");
        let content = "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\rework-cli.js\" %*\r\n";
        std::fs::write(&shim, content).unwrap();
        shim
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("rework-cli");
        std::fs::write(&bin, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }
}

fn read_call_dirs(calls_file: &std::path::Path) -> Vec<String> {
    match std::fs::read_to_string(calls_file) {
        Ok(s) => s.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(),
        Err(_) => Vec::new(),
    }
}

// TS: exit-confirm.test.ts — 退出未确认期间不释放工位、不清理、不返工；确认结束后照常返工
#[tokio::test]
async fn unconfirmed_exit_on_a_real_terminal_holds_the_slot_then_reworks_in_the_same_dir() {
    let mut survivor = WorkerTestSurvivor::spawn();
    let spid = survivor.pid();
    let hold = Arc::new(AtomicBool::new(true));
    let hold_hook = hold.clone();
    let (_ws, data_dir, state, run_ref, mut job, run_id, tid) = setup_lifecycle_fixture_with_pty("worker-e8-real", move |events| {
        let timing = crate::pty::ConfirmTiming {
            quick: Duration::from_millis(50),
            retry: Duration::from_millis(50),
            limit: Duration::from_secs(30),
        };
        let hooks = crate::pty::TestHooks {
            check: Some(Arc::new(move |real| {
                if hold_hook.load(Ordering::SeqCst) {
                    crate::containment::Check { confirmed: false, pids: vec![spid] }
                } else {
                    real.clone()
                }
            })),
            ..Default::default()
        };
        crate::pty::PtyManager::with_test_tuning(events, timing, hooks)
    })
    .await;

    let calls_file = data_dir.join("calls.txt");
    let cli_path = write_rework_cli_fixture(&data_dir, &calls_file);
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(cli_path.to_string_lossy());

    let st_task = state.clone();
    let run_task = run_ref.clone();
    let handle = tokio::spawn(async move {
        lifecycle(&st_task, run_task, job).await;
    });

    let pid_text = spid.to_string();
    let saw_unconfirmed = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(th) = get_thread(&state, &tid).await {
                let line = th["latestLine"].as_str().unwrap_or_default();
                if line.contains("退出未确认") && line.contains(&pid_text) {
                    return th;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("real terminal must enter 退出未确认 with survivor PID");

    assert_eq!(saw_unconfirmed["status"], json!("RUNNING"));
    tokio::time::sleep(Duration::from_millis(500)).await;

    let th_mid = get_thread(&state, &tid).await.expect("thread must exist");
    assert_eq!(th_mid["status"], json!("RUNNING"), "thread must stay RUNNING while unconfirmed");
    assert!(!handle.is_finished(), "lifecycle must not finish (slot held) while unconfirmed");
    assert!(exit_confirm::is_unconfirmed(&state, &tid), "exit_confirm must mark thread unconfirmed");
    let mid_calls = read_call_dirs(&calls_file);
    assert_eq!(mid_calls.len(), 1, "must not rework while unconfirmed: {mid_calls:?}");
    assert!(std::path::Path::new(&mid_calls[0]).exists(), "worktree must remain while unconfirmed");

    let rid = run_id.clone();
    let saved_mid = state.db.call(move |conn| super::super::runs::get_run(conn, &rid)).await.unwrap().unwrap();
    let att_mid = saved_mid["attempts"].as_array().and_then(|a| a.first()).unwrap();
    assert!(
        att_mid.get("exitedAt").is_none() || att_mid["exitedAt"].is_null(),
        "attempt 1 must not have exitedAt while unconfirmed: {att_mid}"
    );

    hold.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish within 120 s").unwrap();

    let end_calls = read_call_dirs(&calls_file);
    assert_eq!(end_calls.len(), 2, "must rework once confirmed: {end_calls:?}");
    assert_eq!(end_calls[1], end_calls[0], "rework must reuse the same worktree directory");

    let rid2 = run_id.clone();
    let saved_end = state.db.call(move |conn| super::super::runs::get_run(conn, &rid2)).await.unwrap().unwrap();
    let attempts = saved_end["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[0]["exitedAt"].as_i64().is_some(), "attempt 1 must have exitedAt after confirm");

    let worktrees = Worktrees::new(&state.data_dir);
    assert!(worktrees.quarantine_list().list().await.is_empty(), "quarantine list must stay empty");
    let th_end = get_thread(&state, &tid).await.unwrap();
    assert_eq!(th_end["attempt"], json!(2));
    assert_eq!(th_end["status"], json!("DONE"));
    assert!(survivor.is_alive(), "unrelated survivor process must remain alive");
    exit_confirm::clear_for_test(&state);
}

// TS: exit-confirm.test.ts — 超过 60 秒确认时限（注入为短时限）：线程失败、工作树隔离、工位释放，返工改用新目录
#[tokio::test]
async fn abandoned_exit_on_a_real_terminal_fails_the_thread_and_quarantines_without_rework() {
    let mut survivor = WorkerTestSurvivor::spawn();
    let spid = survivor.pid();
    let (_ws, data_dir, state, run_ref, mut job, _run_id, tid) = setup_lifecycle_fixture_with_pty("worker-e9-real", move |events| {
        let timing = crate::pty::ConfirmTiming {
            quick: Duration::from_millis(30),
            retry: Duration::from_millis(30),
            limit: Duration::from_millis(400),
        };
        let hooks = crate::pty::TestHooks {
            check: Some(Arc::new(move |_| crate::containment::Check { confirmed: false, pids: vec![spid] })),
            ..Default::default()
        };
        crate::pty::PtyManager::with_test_tuning(events, timing, hooks)
    })
    .await;

    let calls_file = data_dir.join("calls.txt");
    let cli_path = write_rework_cli_fixture(&data_dir, &calls_file);
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(cli_path.to_string_lossy());

    let st_task = state.clone();
    let run_task = run_ref.clone();
    let handle = tokio::spawn(async move {
        lifecycle(&st_task, run_task, job).await;
    });

    tokio::time::timeout(Duration::from_secs(120), handle).await.expect("lifecycle must finish within 120 s").unwrap();

    let th = get_thread(&state, &tid).await.expect("thread must exist");
    assert_eq!(th["status"], json!("FAILED"));
    let pid_text = spid.to_string();
    let latest = th["latestLine"].as_str().unwrap_or_default();
    let summary = th["receipt"]["summary"].as_str().unwrap_or_default();
    assert!(latest.contains("已隔离") && latest.contains(&pid_text), "unexpected latestLine: {latest}");
    assert!(summary.contains("已隔离") && summary.contains(&pid_text), "unexpected receipt summary: {summary}");

    let calls = read_call_dirs(&calls_file);
    assert_eq!(calls.len(), 1, "must not rework after abandoned exit: {calls:?}");
    let quarantined_dir = std::path::PathBuf::from(&calls[0]);
    assert!(quarantined_dir.exists(), "quarantined worktree directory must remain");

    let worktrees = Worktrees::new(&state.data_dir);
    assert!(worktrees.is_quarantined(&quarantined_dir).await, "worktree must be quarantined");
    let entries = worktrees.quarantine_list().list().await;
    assert_eq!(entries.len(), 1, "expected 1 quarantine entry: {entries:?}");
    assert_eq!(entries[0].kind(), Some("unconfirmed"));
    assert_eq!(entries[0].pids(), vec![i64::from(spid)]);
    assert_eq!(entries[0].branch_name(), Some(format!("agentoffice/{tid}").as_str()));
    assert!(survivor.is_alive(), "unrelated survivor process must remain alive");

    let _ = worktrees.quarantine_list().remove(&quarantined_dir).await;
    exit_confirm::clear_for_test(&state);
}

/// L7b: skills are granted to the user's folder, so a run on the internal copy of a local folder
/// project asks for them by that folder; a Git run asks by its workspace, as before.
#[tokio::test]
async fn skills_of_a_local_folder_run_come_from_the_users_folder() {
    for local in [true, false] {
        let (ws, _data_dir, state, run_ref, mut job, _run_id, _tid) = setup_lifecycle_fixture("worker-skills").await;
        let user = util::test_dir("worker-skills-user");
        let (ws, user) = (ws.to_string_lossy().into_owned(), user.to_string_lossy().into_owned());
        std::fs::write(
            state.data_dir.join("skills").join("l7.md"),
            "---\nname: l7-discipline\nprerequisite: true\nscope: worker\n---\n先读再改\n",
        )
        .unwrap();
        let skills = state.skills.list(None);
        let granted = if local { user.clone() } else { ws.clone() };
        state
            .db
            .call(move |conn| {
                let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: None };
                let session = repo::create_session(conn, new, &granted, "claude")?;
                let sid = session["id"].as_str().unwrap();
                let catalog = super::super::plugins::catalog(conn, sid, &skills)?.unwrap();
                let item = catalog["items"].as_array().unwrap().iter().find(|i| i.to_string().contains("l7-discipline")).unwrap().clone();
                let body = json!({"id": item["id"], "enabled": true, "revision": item["revision"], "confirmed": true});
                super::super::plugins::change(conn, sid, &body, &skills)
            })
            .await
            .unwrap();
        {
            let mut run = run_ref.lock().await;
            run.workspace_key = user.clone();
            run.disable_prerequisites = false;
            if local {
                run.evidence.insert("targetKind".into(), json!("localFolder"));
            }
        }
        job.level = Level::Medium;
        let seen: Arc<StdMutex<Vec<(String, String)>>> = Arc::default();
        let sink = seen.clone();
        lifecycle_with(&state, run_ref, job, move |_, _, _, _, _, _, prompt| {
            sink.lock().unwrap().push((prompt.blocks.prerequisite_hint, prompt.workspace));
            async {
                let exit = Exit { code: Some(1), timed_out: false, started: true };
                RunOutcome { exit, abandoned: None, setup_failed: None, prompt_chars: 0, too_long: None }
            }
        })
        .await;
        let seen = seen.lock().unwrap();
        let (hint, folder) = seen.first().expect("the member was started");
        assert_eq!(folder, if local { &user } else { &ws });
        assert!(hint.contains("l7-discipline"), "local={local} hint={hint:?}");
    }
}

/// See `in_git_hook`: a whole worker run, in the work tree the kernel made for it.
#[tokio::test]
async fn a_worker_does_not_get_the_git_variables_of_a_hook() {
    let Some(probe) =
        crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_worker_does_not_get_the_git_variables_of_a_hook")).await
    else {
        return;
    };
    let (ws, _data_dir, state, run_ref, mut job, _run_id, _tid) = setup_lifecycle_fixture("worker-git-hook").await;
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(probe.cli());
    tokio::time::timeout(Duration::from_secs(120), lifecycle(&state, run_ref, job)).await.expect("the worker run ends");
    probe.check(&ws, true);
    exit_confirm::clear_for_test(&state);
}

/// Whoever wants to say something to a member has to know its run: that is told as soon as there is one, before anything
/// else about the member changes, and every attempt is another one.
#[tokio::test]
async fn the_run_of_a_member_is_told_as_soon_as_it_is_at_work() {
    let (_ws, data_dir, state, run_ref, mut job, _run_id, tid) = setup_lifecycle_fixture("worker-run-told").await;
    let cli = write_cli_fixture(&data_dir, "process.stdin.on('data', () => process.exit(0)); setInterval(() => {}, 1000);");
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(cli.to_string_lossy());
    let mut events = state.hub.tap_for_test();
    let member = tokio::spawn({
        let state = state.clone();
        async move { lifecycle(&state, run_ref, job).await }
    });
    let mut runs: Vec<String> = Vec::new();
    tokio::time::timeout(Duration::from_secs(120), async {
        while runs.len() < 2 {
            let event = events.recv().await.expect("the hub is there");
            let Some(run) = event["thread"]["memberRun"].as_str().filter(|_| event["type"] == "THREAD_UPDATED") else { continue };
            if runs.iter().any(|known| known == run) {
                continue;
            }
            assert_eq!(event["thread"]["progress"], json!(20), "nothing has changed since it was started");
            runs.push(run.to_string());
            let line = super::super::say::Line { text: "go", id: Some("a-1"), run: Some(run), received: tokio::time::Instant::now() };
            // It leaves when it reads that: whether it was still there afterwards does not matter here.
            if let Err(error) = super::super::say::say(&state, &tid, line).await {
                assert_eq!(error.code, Some("THREAD_INPUT_UNCONFIRMED"));
            }
        }
    })
    .await
    .expect("two attempts are told");
    state.pty.abandon_all(Duration::from_secs(10)).await;
    member.abort();
    exit_confirm::clear_for_test(&state);
}

/// A member that no file could be opened for: its log has the line, and the receipt's reason is read from there. Why it
/// was also goes to the card, when nobody of the run could be started.
#[tokio::test]
async fn a_member_that_did_not_start_says_why_in_its_log() {
    let (_dir, state) = exit_confirm::test_state("worker-not-started");
    let long = prompt_too_long_message(7);
    for (failure, line, why) in [
        (SpawnFailure::NoOpenFiles("到了上限（256 个）".into()), "[成员没有启动] 到了上限（256 个）", "到了上限（256 个）"),
        (SpawnFailure::Other("无法启动进程".into()), "[执行异常] 无法启动进程", "Codex 启动不起来（无法启动进程）"),
        (SpawnFailure::TooLong(crate::process::cmdline::TooLong { units: 40_000, limit: 32_767 }), "[任务说明太长] ", long.as_str()),
    ] {
        let too_long = matches!(failure, SpawnFailure::TooLong(_));
        let rt = Runtime::new("t", "s", "task");
        let outcome = not_started(&state, &rt, "Codex", failure, 7);
        let log = super::super::text::strip_csi(&rt.log());
        assert!(log.contains(line), "{line}: {log:?}");
        assert_eq!((outcome.exit.code, outcome.exit.started, outcome.too_long.is_some()), (Some(1), false, too_long));
        assert_eq!(rt.refused.lock().unwrap().as_deref(), Some(why), "{line}: what the card says");
    }
}

/// macOS has no degraded terminal: its members never have a shim.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_degraded_member_says_so_and_keeps_its_work() {
    for (tag, denied) in [("worker-degraded", true), ("worker-contained", false)] {
        let (_ws, data_dir, state, run_ref, mut job, _run_id, tid) = setup_lifecycle_fixture(tag).await;
        let cli = write_cli_fixture(&data_dir, "require('fs').writeFileSync('b.txt', 'made\\n');console.log('Created b.txt');");
        job.agent["installed"] = json!(true);
        job.agent["executablePath"] = json!(cli.to_string_lossy());
        let denied = denied.then(crate::containment::denied::deny);
        tokio::time::timeout(Duration::from_secs(120), lifecycle(&state, run_ref, job)).await.expect("it ends");

        let thread = get_thread(&state, &tid).await.unwrap();
        let log = super::super::text::strip_csi(thread["logSnapshot"].as_str().unwrap_or_default());
        let at = |what: &str| log.find(what);
        assert_eq!(thread["status"], json!("DONE"), "{log}");
        assert!(Worktrees::new(&state.data_dir).quarantine_list().list().await.is_empty());
        assert!(at("[退出未确认]").is_none(), "{log}");
        if denied.is_some() {
            let started = at("[降级启动] 系统没能给它完整的进程收容").expect("said at the start");
            let ended = at("[降级启动] 主进程已结束；这次是降级启动的，没能确认它启动的其他进程都退出了。").expect("said at the end");
            assert!(started < at("Created b.txt").unwrap() && at("[进程退出 code=0]").unwrap() < ended, "{log}");
        } else {
            assert!(at("降级").is_none() && at("[进程退出 code=0]").is_some(), "{log}");
        }
        exit_confirm::clear_for_test(&state);
    }
}

/// Of one that had to be given up only the lines about that speak: "the main process has ended" would say less.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_degraded_member_that_was_given_up_says_only_that() {
    let survivor = WorkerTestSurvivor::spawn();
    let spid = survivor.pid();
    let (_ws, data_dir, state, run_ref, mut job, _run_id, tid) = setup_lifecycle_fixture_with_pty("worker-degraded-left", move |events| {
        let short = Duration::from_millis(30);
        let timing = crate::pty::ConfirmTiming { quick: short, retry: short, limit: Duration::from_millis(400) };
        let hooks = crate::pty::TestHooks {
            check: Some(Arc::new(move |_| crate::containment::Check { confirmed: false, pids: vec![spid] })),
            ..Default::default()
        };
        crate::pty::PtyManager::with_test_tuning(events, timing, hooks)
    })
    .await;
    job.agent["installed"] = json!(true);
    job.agent["executablePath"] = json!(write_cli_fixture(&data_dir, "console.log('done');").to_string_lossy());
    let denied = crate::containment::denied::deny();
    tokio::time::timeout(Duration::from_secs(120), lifecycle(&state, run_ref, job)).await.expect("it ends");
    drop(denied);

    let thread = get_thread(&state, &tid).await.unwrap();
    let log = super::super::text::strip_csi(thread["logSnapshot"].as_str().unwrap_or_default());
    assert_eq!(thread["status"], json!("FAILED"), "{log}");
    assert!(log.contains("[降级启动] 系统没能给它") && log.contains("[进程退出 code="), "{log}");
    assert!(!log.contains("主进程已结束"), "{log}");
    for entry in Worktrees::new(&state.data_dir).quarantine_list().list().await {
        assert_eq!(entry.pids(), vec![i64::from(spid)]);
    }
    exit_confirm::clear_for_test(&state);
}

/// The first try of a member makes a work tree at `pkg` in its own and is refused. The kernel takes its folder away and
/// gives the same place to the second one, which puts plain files there. Git still has the registration of the first.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_told_to_rework_may_use_the_folder_where_its_last_try_made_a_work_tree() {
    let (ws, _data, state, run_ref, mut job, _run, tid) = setup_lifecycle_fixture("worker-rework-same-folder").await;
    let scope = json!(["b.txt", "pkg"]);
    job.task["writeScope"] = scope.clone();
    run_ref.lock().await.tasks[0]["writeScope"] = scope;
    let tries: Arc<StdMutex<Vec<(std::path::PathBuf, String)>>> = Arc::default();
    let (seen, project) = (tries.clone(), ws.to_path_buf());
    lifecycle_with(&state, run_ref.clone(), job, move |_state, _rt, _job, thread, ctx, _timeout_s, _prompt| {
        let (seen, project) = (seen.clone(), project.clone());
        async move {
            let root = ctx.execution_path.clone();
            seen.lock().unwrap().push((root.clone(), thread["reworkReason"].as_str().unwrap_or_default().to_string()));
            if thread["attempt"] == 1 {
                let made =
                    crate::worktree::git_limited(&root, &["worktree", "add", "-q", "-b", "inner", "pkg"], Duration::from_secs(10)).await;
                assert!(made.ok, "{made:?}");
            } else {
                assert!(project.join(".git/worktrees/pkg/gitdir").exists(), "the scene: the registration was left behind");
                std::fs::create_dir(root.join("pkg")).unwrap();
            }
            std::fs::write(root.join("pkg/new.txt"), "a plain file\n").unwrap();
            std::fs::write(root.join("b.txt"), "mine\n").unwrap();
            RunOutcome {
                exit: Exit { code: Some(0), timed_out: false, started: true },
                abandoned: None,
                setup_failed: None,
                prompt_chars: 0,
                too_long: None,
            }
        }
    })
    .await;
    let tries = tries.lock().unwrap().clone();
    assert_eq!(tries.len(), 2, "{tries:?}");
    assert_eq!(tries[0].0, tries[1].0, "the scene: the same place");
    assert!(tries[1].1.contains("还套着另一个工作树 / 仓库：pkg；"), "{tries:?}");
    let thread = get_thread(&state, &tid).await.unwrap();
    assert_eq!((&thread["status"], &thread["attempt"]), (&json!("DONE"), &json!(2)), "{thread}");
    let run = run_ref.lock().await;
    let at = run.integration.as_ref().unwrap().source_ref().await;
    for (file, content) in [("pkg/new.txt", "a plain file"), ("b.txt", "mine")] {
        let shown = crate::worktree::git_limited(&ws, &["show", &format!("{at}:{file}")], Duration::from_secs(10)).await;
        assert_eq!((shown.ok, shown.stdout.trim()), (true, content), "{file}: {shown:?}");
    }
}

#[path = "worker_limits_tests.rs"]
mod limits;
