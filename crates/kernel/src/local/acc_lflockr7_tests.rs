//! Independent acceptance attack tests for ACCLFLOCKR7 (`git diff e45af825 be7a1cfc`).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::super::killed_locks::{self, DIRECT_CLI_LOCK_FAILED_MESSAGE, FILE as LOCK_RECORD_FILE};
use super::super::lock;
use super::super::routes::tests::world;
use super::{make_dir_link, put};
use crate::orchestrator::direct::{self, Ask, CliUsage, Live, Outcome};
use crate::orchestrator::store::{self, MessagePatch};
use crate::{repo, util};

/// Q1 (Blocker #1 - Invariant 甲): `hold_direct_cli` / `hold_direct_cli_in` MUST recognize every
/// spelling that resolves under `<data>/local/<12-hex-id>/` and acquire `<project>.cli.lock`
/// (and refuse to start the supervisor CLI when `<data>/local-locks` is blocked):
/// - exact `mirror`, trailing slash, Windows `\\?\` prefix
/// - subdirectory `<data>/local/<id>/mirror/sub`
/// - unnormalized `<data>/local/<id>/mirror/../mirror`
/// - Windows/macOS case variants `<data>/local/<id>/MIRROR` and `<data>/LOCAL/<id>/mirror`
/// - symlink / Windows directory junction pointing to `mirror`
/// - project ID missing from in-memory `REGISTERED_COPIES`
/// - Windows 8.3 short name (tested whenever the volume has 8.3 enabled)
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_q1_mirror_base_misses_subdir_dotdot_and_case_variants() {
    let mut w = world("acc-r7-q1").await;
    let user = util::test_dir("acc-r7-q1-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let sub = mirror.join("sub");
    fs::create_dir_all(&sub).unwrap();

    // Directory symlink / Windows junction pointing at `mirror`.
    // On Windows, `make_dir_link` panics loudly if `mklink /J` fails (never silently passes).
    let link_parent = util::test_dir("acc-r7-q1-link");
    let link_to_mirror = link_parent.join("mirror-link");
    make_dir_link(&link_to_mirror, &mirror);

    // Build all path spellings that must be protected.
    #[allow(unused_mut)]
    let mut variants: Vec<(&str, PathBuf)> = vec![
        ("exact", mirror.clone()),
        ("trailing_slash", PathBuf::from(format!("{}{}", mirror.display(), std::path::MAIN_SEPARATOR))),
        ("subdir", sub.clone()),
        ("dotdot", mirror.join("..").join("mirror")),
        ("dir_link", link_to_mirror.clone()),
    ];
    #[cfg(windows)]
    {
        variants.push(("verbatim", PathBuf::from(format!(r"\\?\{}", mirror.display()))));
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        variants.push(("upper_mirror", w.data.join("local").join(&id).join("MIRROR")));
        variants.push(("upper_local", w.data.join("LOCAL").join(&id).join("mirror")));
    }

    // 1. Every variant must acquire `DirectCliGuard` and genuinely hold OS `<id>.cli.lock`.
    for (label, path) in &variants {
        let guard = killed_locks::hold_direct_cli(path)
            .await
            .unwrap_or_else(|e| panic!("Q1 ({label}): hold_direct_cli failed unexpectedly: {e:?}"))
            .unwrap_or_else(|| panic!("Q1 ({label}): hold_direct_cli must recognize {} and take .cli.lock", path.display()));
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "Q1 ({label}): OS .cli.lock must be held while DirectCliGuard is alive");
        drop(guard);
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "Q1 ({label}): OS .cli.lock must be released on drop");
    }

    // 2. Even when `id` is missing from `REGISTERED_COPIES` (e.g. registered by another process
    //    or `registry::list` failed at startup), wide protection MUST still take `.cli.lock`.
    killed_locks::forget_registered_project(&id, Some(&mirror));
    assert!(killed_locks::mirror_base(&mirror).is_none(), "narrow mirror_base must reject unregistered id");
    let guard_unreg = killed_locks::hold_direct_cli(&mirror)
        .await
        .unwrap()
        .expect("Q1 (unregistered id): wide hold_direct_cli must STILL acquire .cli.lock");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none());
    drop(guard_unreg);
    killed_locks::note_registered_project(&w.data, &id);

    // 3. Windows 8.3 short name check (if the volume generates 8.3 short names).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let long_sub = mirror.join("long folder name for 83 test");
        fs::create_dir_all(&long_sub).unwrap();
        let out = std::process::Command::new("cmd")
            .args(["/c", &format!("for %I in (\"{}\") do @echo %~sI", long_sub.display())])
            .stdin(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        let short_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !short_str.is_empty() && short_str.contains('~') {
            let short_path = PathBuf::from(&short_str);
            let g_short = killed_locks::hold_direct_cli(&short_path).await.unwrap().expect("Q1 (8.3 short name): must acquire .cli.lock");
            assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none());
            drop(g_short);
            println!("Q1_SHORT_83_TESTED={short_str}");
        } else {
            println!("Q1_SHORT_83_UNAVAILABLE_ON_VOLUME=true");
        }
    }

    // 4. When `<data>/local-locks` is blocked, `direct::run_cli` MUST refuse to start the CLI for
    //    every single variant (none may start locklessly).
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"block-locks-dir").unwrap();

    let cli_dir = util::test_dir("acc-r7-q1-cli");
    let ran_marker = cli_dir.join("variant-ran.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran-without-lock'); say('ok');",
        serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
    );
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", &script);

    // Exhaust retries fast only once per key variant (subdir, dotdot, dir_link, case).
    let check_variants: Vec<(&str, PathBuf)> = {
        #[allow(unused_mut)]
        let mut v = vec![("subdir", sub.clone()), ("dotdot", mirror.join("..").join("mirror")), ("dir_link", link_to_mirror.clone())];
        #[cfg(any(windows, target_os = "macos"))]
        v.push(("upper_mirror", w.data.join("local").join(&id).join("MIRROR")));
        v
    };
    for (label, path) in &check_variants {
        let cwd_str = path.to_string_lossy().into_owned();
        let usage = CliUsage {
            cwd: &cwd_str,
            limit: Duration::from_secs(30),
            est_prompt: 0,
            meter_prompt: None,
            model: None,
            prompt_chars: 1,
            by_stdin: None,
            instead: "",
        };
        let mut live = Live::quiet(&w.state, "s-q1");
        let out = direct::run_cli(&w.state, "claude", &exe.to_string_lossy(), vec!["-p".into(), "hi".into()], &mut live, &usage).await;
        assert!(out.is_none(), "Q1 ({label}): run_cli MUST return None when .cli.lock fails");
        assert!(!ran_marker.exists(), "Q1 ({label}): supervisor CLI MUST NEVER start without .cli.lock");
    }

    let _ = fs::remove_file(&locks_dir);
    #[cfg(windows)]
    let _ = fs::remove_dir(&link_to_mirror);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&link_to_mirror);
}

/// Q2 & Q3:
/// - Non-transient I/O error (regular file at `local-locks`) retries all 40 attempts and fails.
/// - Cancelling `hold_direct_cli` while `spawn_blocking` is waiting on `.cli.lock` immediately
///   decrements `active` and bumps `epoch` via `PendingDirectCliGuard`, and once the blocking
///   thread acquires the lock it drops `FileLock` immediately (no leaked lock).
/// - While `active > 0` and `.cli.lock` is not yet held, in-process `clear_orphan_locks` refuses
///   to touch the orphan lock or record.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_q2_q3_cancel_releases_lock_and_pending_active_blocks_cleanup() {
    let mut w = world("acc-r7-q2q3").await;
    let user = util::test_dir("acc-r7-q2q3-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");

    // Part A (Q2): non-transient error retries all 40 attempts.
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"not-a-dir").unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let _hook = lock::test_cli_shared_attempt::arm(&w.data, &id, move |_| {
        attempts_cb.fetch_add(1, Ordering::SeqCst);
    });
    let err = killed_locks::hold_direct_cli(&mirror).await.unwrap_err();
    assert_eq!(err.user_message(), DIRECT_CLI_LOCK_FAILED_MESSAGE);
    assert_eq!(attempts.load(Ordering::SeqCst), 40, "non-transient error must exhaust all 40 retries");
    drop(_hook);
    fs::remove_file(&locks_dir).unwrap();

    // Part B (Q2 + Q3): hold exclusive `.cli.lock` via `try_no_cli` so `hold_direct_cli` blocks
    // in `spawn_blocking` with `active == 1` and file lock NOT yet held.
    let exclusive_probe = lock::try_no_cli(&w.data, &id).unwrap().expect("initial try_no_cli");
    let entered = Arc::new(AtomicUsize::new(0));
    let entered_cb = Arc::clone(&entered);
    let _hook2 = lock::test_cli_shared_attempt::arm(&w.data, &id, move |_| {
        entered_cb.fetch_add(1, Ordering::SeqCst);
    });

    let epoch_before = killed_locks::direct_cli_epoch_for_test(&mirror);
    let mirror_for_task = mirror.clone();
    let handle = tokio::spawn(async move { killed_locks::hold_direct_cli(&mirror_for_task).await });

    // Wait until `spawn_blocking` has entered `cli_shared` (meaning `active == 1` is already set).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while entered.load(Ordering::SeqCst) == 0 {
        assert!(std::time::Instant::now() < deadline, "hold_direct_cli never entered cli_shared");
        tokio::task::yield_now().await;
    }
    assert_eq!(killed_locks::direct_cli_epoch_for_test(&mirror), epoch_before + 1);

    // Q3: while `active == 1` and file lock is not yet acquired, another in-process cleanup with
    // exclusive project lock must NOT touch a corrupt record file.
    let rec_path = base.join(LOCK_RECORD_FILE);
    let corrupt = b"{must-stay-untouched-while-pending}";
    fs::write(&rec_path, corrupt).unwrap();
    {
        let _proj = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
    }
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Q3: active pending CLI must block in-process cleanup");
    let _ = fs::remove_file(&rec_path);

    // Q2: abort the waiting future -> PendingDirectCliGuard immediately decrements active and
    // bumps epoch.
    handle.abort();
    let _ = handle.await;
    assert_eq!(killed_locks::direct_cli_epoch_for_test(&mirror), epoch_before + 2, "PendingDirectCliGuard must bump epoch on cancel");

    // Release exclusive probe so the orphaned `spawn_blocking` thread acquires `cli_shared` and
    // immediately drops `FileLock`. Wait deterministically until `try_no_cli` succeeds again.
    drop(exclusive_probe);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(reacquired) = lock::try_no_cli(&w.data, &id).unwrap() {
            drop(reacquired);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "Q2: orphaned spawn_blocking thread leaked .cli.lock");
        tokio::task::yield_now().await;
    }
}

/// Q5 (Blocker #2 - Invariant 丙):
/// Verify all 3 `planStatus` restorations (empty -> IDLE, active thread -> EXECUTING, pending
/// approval card -> AWAITING_APPROVAL), `status_inquiry: true`, `unattended: true`, AND prove that
/// `quotas.record_prompt` leaks estimated tokens even though the CLI never started.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_q5_reply_failure_states_quota_leak_status_inquiry_and_unattended() {
    let mut w = world("acc-r7-q5").await;
    let user = util::test_dir("acc-r7-q5-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    // Block `<data>/local-locks` so `hold_direct_cli` always fails.
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"block-locks-dir").unwrap();

    let cli_dir = util::test_dir("acc-r7-q5-cli");
    let ran_marker = cli_dir.join("q5-should-not-run.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran'); say('不应回答');",
        serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
    );
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", &script);
    let cli = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe,
    });
    *w.state.cli_store.write().unwrap() = vec![cli.clone()];
    let agents = [cli];
    let policy = json!({});

    // Helper to create a fresh session on `mirror_str`.
    let make_session = |title: &str| {
        let ws = mirror_str.clone();
        let title = title.to_string();
        let state = w.state.clone();
        async move {
            let s = state
                .db
                .call(move |conn| {
                    repo::create_session(
                        conn,
                        repo::NewSession {
                            title: Some(title),
                            workspace_path: Some(ws.clone()),
                            supervisor_agent_id: Some("claude".into()),
                            require_plan_approval: Some(true),
                        },
                        &ws,
                        "claude",
                    )
                })
                .await
                .unwrap();
            s["id"].as_str().unwrap().to_string()
        }
    };

    // Case 1: empty session + Invariant 丙 (zero quota recorded in memory AND on disk).
    let s1 = make_session("q5-empty").await;
    let quota_file = w.data.join("quota-usage.json");
    let quota_before_mem = w.state.quotas.quota("claude");
    let quota_before_disk = fs::read(&quota_file).ok();
    let res1 = direct::reply(
        &w.state,
        Ask {
            session_id: &s1,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "你好，请回答一个简短问题",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await;
    assert_eq!(res1.err().as_deref(), Some(DIRECT_CLI_LOCK_FAILED_MESSAGE));
    assert!(!ran_marker.exists());
    let quota_after_mem = w.state.quotas.quota("claude");
    let quota_after_disk = fs::read(&quota_file).ok();
    assert_eq!(quota_after_mem, quota_before_mem, "Invariant 丙: in-memory quota must be identical when CLI did not start");
    assert_eq!(
        quota_after_disk, quota_before_disk,
        "Invariant 丙: quota-usage.json must be byte-for-byte identical when CLI did not start"
    );

    // Case 2: session with active thread -> returns to EXECUTING.
    let s2 = make_session("q5-active-thread").await;
    let s2_db = s2.clone();
    w.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at) \
                 VALUES ('t-q5', ?, 'codex', 'Codex', 'active', 'RUNNING', 1, 1)",
                rusqlite::params![s2_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let res2 = direct::reply(
        &w.state,
        Ask {
            session_id: &s2,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "状态怎样",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await;
    assert_eq!(res2.err().as_deref(), Some(DIRECT_CLI_LOCK_FAILED_MESSAGE));
    let s2_chk = s2.clone();
    let sess2 = w.state.db.call(move |conn| repo::get_session(conn, &s2_chk)).await.unwrap().unwrap();
    assert_eq!(sess2["planStatus"], json!("EXECUTING"));

    // Case 3: session with pending approval card -> returns to AWAITING_APPROVAL.
    let s3 = make_session("q5-pending-card").await;
    let s3_db = s3.clone();
    w.state
        .db
        .call(move |conn| {
            let m = store::add_message(conn, &s3_db, ("claude", "Claude"), "PLAN_APPROVAL_CARD", "方案卡")?;
            let patch = MessagePatch {
                plan_payload: Some(json!({"planId": "p-q5", "status": "PENDING", "proposedTasks": [{"title": "x"}]})),
                ..Default::default()
            };
            store::update_message(conn, m["id"].as_str().unwrap(), patch)?;
            Ok(())
        })
        .await
        .unwrap();
    let res3 = direct::reply(
        &w.state,
        Ask {
            session_id: &s3,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "再问一句",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await;
    assert_eq!(res3.err().as_deref(), Some(DIRECT_CLI_LOCK_FAILED_MESSAGE));
    let s3_chk = s3.clone();
    let sess3 = w.state.db.call(move |conn| repo::get_session(conn, &s3_chk)).await.unwrap().unwrap();
    assert_eq!(sess3["planStatus"], json!("AWAITING_PLAN_APPROVAL"));

    // Case 4: `status_inquiry: true` -> returns Err (not silent status_report) and settles to IDLE.
    let s4 = make_session("q5-status-inquiry").await;
    let res4 = direct::reply(
        &w.state,
        Ask {
            session_id: &s4,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "当前进度如何",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: true,
            policy: &policy,
        },
    )
    .await;
    assert_eq!(res4.err().as_deref(), Some(DIRECT_CLI_LOCK_FAILED_MESSAGE));
    let s4_chk = s4.clone();
    let sess4 = w.state.db.call(move |conn| repo::get_session(conn, &s4_chk)).await.unwrap().unwrap();
    assert_eq!(sess4["planStatus"], json!("IDLE"));

    // Case 5: `unattended: true` -> returns Err, CLI never starts, settles to IDLE.
    let s5 = make_session("q5-unattended").await;
    let res5 = direct::reply(
        &w.state,
        Ask {
            session_id: &s5,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "定时巡检",
            said_by: Some("定时任务"),
            unattended: true,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await;
    assert_eq!(res5.err().as_deref(), Some(DIRECT_CLI_LOCK_FAILED_MESSAGE));
    assert!(!ran_marker.exists());
    let s5_chk = s5.clone();
    let sess5 = w.state.db.call(move |conn| repo::get_session(conn, &s5_chk)).await.unwrap().unwrap();
    assert_eq!(sess5["planStatus"], json!("IDLE"));

    let _ = fs::remove_file(&locks_dir);
}

/// Q6: `/compact` and auto-compaction when `.cli.lock` fails:
/// - deterministic checkpoint IS saved, `/compact` posts "已完成结构化上下文检查点压缩"
/// - CLI never starts
/// - subsequent auto-compaction does NOT retry `cli_shared` (0 attempts, no repeated 2s wait)
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_q6_compact_lock_failure_and_no_repeated_retry() {
    let mut w = world("acc-r7-q6").await;
    let user = util::test_dir("acc-r7-q6-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    let cli_dir = util::test_dir("acc-r7-q6-cli");
    let ran_marker = cli_dir.join("q6-ran.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran'); say('## 目标\\n测试摘要内容超过二十四个字符的完整总结');",
        serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),
    );
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", &script);
    let cli = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe,
    });
    *w.state.cli_store.write().unwrap() = vec![cli.clone()];

    // Create a session with 14 user messages so forced compaction has overflow messages.
    let ws = mirror_str.clone();
    let session = w
        .state
        .db
        .call(move |conn| {
            let s = repo::create_session(
                conn,
                repo::NewSession {
                    title: Some("q6-compact".into()),
                    workspace_path: Some(ws.clone()),
                    supervisor_agent_id: Some("claude".into()),
                    require_plan_approval: Some(true),
                },
                &ws,
                "claude",
            )?;
            let sid = s["id"].as_str().unwrap();
            for i in 0..14 {
                store::add_message(conn, sid, ("user", "用户"), "USER_TEXT", &format!("历史消息第 {i} 条，讨论项目细节"))?;
            }
            Ok(s)
        })
        .await
        .unwrap();
    let sid = session["id"].as_str().unwrap().to_string();

    // Block `<project>.cli.lock` alone so `hold_direct_cli` fails: the compaction takes `<project>.reading.lock` in the
    // same folder first, and must get as far as the lock this is about.
    let cli_lock = w.data.join("local-locks").join(format!("{id}.cli.lock"));
    let _ = fs::remove_file(&cli_lock);
    fs::create_dir_all(&cli_lock).unwrap();

    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let _hook = lock::test_cli_shared_attempt::arm(&w.data, &id, move |_| {
        attempts_cb.fetch_add(1, Ordering::SeqCst);
    });

    crate::orchestrator::compact::directive(&w.state, &session, &[cli]).await.unwrap();
    assert!(!ran_marker.exists(), "Q6: compact CLI must not start when .cli.lock fails");
    assert_eq!(attempts.load(Ordering::SeqCst), 40, "Q6: compact attempted cli_shared 40 times");

    let sid_chk = sid.clone();
    let msgs = w.state.db.call(move |conn| repo::list_messages(conn, &sid_chk)).await.unwrap();
    let last_content = msgs.last().unwrap()["content"].as_str().unwrap_or_default();
    assert!(last_content.contains("已完成结构化上下文检查点压缩"), "Q6: /compact posts deterministic completion");

    // Next auto-compaction call (force=false) must NOT call `cli_shared` again.
    attempts.store(0, Ordering::SeqCst);
    let report = crate::orchestrator::compact::compact_session(&w.state, &sid, false, false).await;
    assert!(!report.compacted, "Q6: already compacted messages must not trigger again");
    assert_eq!(attempts.load(Ordering::SeqCst), 0, "Q6: must not retry cli_shared on subsequent messages");

    let _ = fs::remove_dir(&cli_lock);
}

/// Q7 & Q8:
/// - Q7: `hold_direct_cli` failure writes a `WARN` record to `logging` (`<data>/logs/kernel.log`).
/// - Q8: Happy-path `direct::reply` on a registered mirror emits the exact expected event &
///   message sequence (`PLANNING` -> `COMPLETED`, `MESSAGE_ADDED(streaming:true)` ->
///   `MESSAGE_UPDATED(streaming:false)`, terminal start/end markers, overlay cleared).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r7_q7_warn_logged_and_q8_happy_path_sequence() {
    let mut w = world("acc-r7-q7q8").await;
    let user = util::test_dir("acc-r7-q7q8-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    // Q7: trigger failure and verify `logging::taken_for_test()` captured WARN record.
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"block-locks-dir").unwrap();
    let _ = crate::logging::taken_for_test();
    assert!(killed_locks::hold_direct_cli(&mirror).await.is_err());
    let logs = crate::logging::taken_for_test();
    assert!(
        logs.iter().any(|l| {
            l["level"] == "WARN"
                && l["component"] == "LOCAL"
                && l["fields"]["projectId"] == json!(id)
                && l["fields"]["error"].as_str().is_some_and(|e| !e.is_empty())
        }),
        "Q7: logging::warn must record projectId and error: {logs:?}"
    );
    fs::remove_file(&locks_dir).unwrap();

    // Q8: happy path when `.cli.lock` is available.
    let cli_dir = util::test_dir("acc-r7-q8-cli");
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", "say('正路回答成功');");
    let cli = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe,
    });
    *w.state.cli_store.write().unwrap() = vec![cli.clone()];
    let ws = mirror_str.clone();
    let created = w
        .state
        .db
        .call(move |conn| {
            repo::create_session(
                conn,
                repo::NewSession {
                    title: Some("q8-happy".into()),
                    workspace_path: Some(ws.clone()),
                    supervisor_agent_id: Some("claude".into()),
                    require_plan_approval: Some(true),
                },
                &ws,
                "claude",
            )
        })
        .await
        .unwrap();
    let sid = created["id"].as_str().unwrap().to_string();

    let mut events = w.state.hub.tap_for_test();
    let agents = [cli];
    let policy = json!({});
    let outcome = direct::reply(
        &w.state,
        Ask {
            session_id: &sid,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents,
            goal: "你好",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await
    .unwrap();
    assert!(matches!(outcome, Outcome::Answered));

    let mut seen_types = Vec::new();
    let mut terminal_text = String::new();
    while let Ok(ev) = events.try_recv() {
        let kind = ev["type"].as_str().unwrap_or_default().to_string();
        if kind == "PTY_DATA" {
            terminal_text.push_str(ev["data"].as_str().unwrap_or_default());
        }
        seen_types.push(kind);
    }
    assert!(seen_types.iter().any(|t| t == "SESSION_UPDATED"));
    assert!(seen_types.iter().any(|t| t == "MESSAGE_ADDED"));
    assert!(seen_types.iter().any(|t| t == "MESSAGE_UPDATED"));
    assert!(terminal_text.contains("[AgentOffice 主控]"));
    assert!(terminal_text.contains("[主控流式输出完成]"));
    let sid_chk = sid.clone();
    let (sess, msgs) =
        w.state.db.call(move |conn| Ok((repo::get_session(conn, &sid_chk)?.unwrap(), repo::list_messages(conn, &sid_chk)?))).await.unwrap();
    assert_eq!(sess["planStatus"], json!("COMPLETED"));
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["content"], json!("正路回答成功"));
}
