//! LFLOCKR9 regression, invariant, blind-spot, and happy-path recording tests.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::killed_locks::{self, DIRECT_CLI_LOCK_FAILED_MESSAGE, FILE as LOCK_RECORD_FILE};
use super::super::lock;
use super::super::routes::tests::world;
use super::{make_dir_link, put};
use crate::orchestrator::direct::{self, Ask, Outcome};
use crate::{repo, util};

/// Golden happy-path recording test (Invariant 丙):
/// Verifies that DB writes, hub event sequence, terminal output, and persisted `quota-usage.json`
/// match the `be7a1cfc` baseline item-by-item when `.cli.lock` is acquired.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_happy_path_recording_matches_baseline() {
    let mut w = world("acc-r9-happy-rec").await;
    let user = util::test_dir("acc-r9-happy-rec-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    let cli_dir = util::test_dir("acc-r9-happy-rec-cli");
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", "say('录像基线回答');");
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
                    title: Some("r9-happy-rec".into()),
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
            goal: "简短打个招呼",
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

    let mut trace = Vec::new();
    let mut terminal_text = String::new();
    while let Ok(ev) = events.try_recv() {
        let kind = ev["type"].as_str().unwrap_or_default();
        match kind {
            "SESSION_UPDATED" => {
                trace.push(format!("SESSION_UPDATED:{}:{}", ev["session"]["planStatus"], ev["session"]["progress"]));
            }
            "AGENTS_UPDATED" => {
                let sup = ev["agents"].as_array().and_then(|arr| arr.iter().find(|a| a["id"] == "claude")).cloned().unwrap_or(Value::Null);
                let used = sup["quota"]["usedTokens"].as_u64().unwrap_or(0);
                let prompt = sup["quota"]["promptTokens"].as_u64().unwrap_or(0);
                trace.push(format!("AGENTS_UPDATED:{}:{}:used={used}:prompt={prompt}", sup["status"], sup["progress"]));
            }
            "MESSAGE_ADDED" => {
                trace.push(format!(
                    "MESSAGE_ADDED:{}:streaming={}:content={}",
                    ev["message"]["type"], ev["message"]["streaming"], ev["message"]["content"]
                ));
            }
            "MESSAGE_STREAM_DELTA" => {
                trace.push(format!("MESSAGE_STREAM_DELTA:delta={}:content={}", ev["delta"], ev["content"]));
            }
            "MESSAGE_UPDATED" => {
                trace.push(format!(
                    "MESSAGE_UPDATED:{}:streaming={}:content={}",
                    ev["message"]["type"], ev["message"]["streaming"], ev["message"]["content"]
                ));
            }
            "PTY_DATA" => {
                let data = ev["data"].as_str().unwrap_or_default();
                let reset = ev["reset"].as_bool().unwrap_or(false);
                terminal_text.push_str(data);
                trace.push(format!("PTY_DATA:reset={reset}:data={data:?}"));
            }
            other => {
                trace.push(format!("OTHER:{other}"));
            }
        }
    }

    let sid_chk = sid.clone();
    let (sess, msgs) =
        w.state.db.call(move |conn| Ok((repo::get_session(conn, &sid_chk)?.unwrap(), repo::list_messages(conn, &sid_chk)?))).await.unwrap();
    // `record_prompt` writes 642 synchronously before spawning the CLI, while `record_stream_delta`
    // updates memory to 652 and schedules a delayed disk write (`schedule_persist`, 300 ms).
    // Wait deterministically for that planned write thread to finish instead of racing it.
    assert_eq!(w.state.quotas.planned_writes_done(), 1, "streamed answer must schedule and finish exactly one delayed quota write");
    let quota_disk: Value = serde_json::from_slice(&fs::read(w.data.join("quota-usage.json")).unwrap()).unwrap();
    let claude_disk = &quota_disk["claude"];

    // Compare item-by-item against the `be7a1cfc` baseline recorded before LFLOCKR9 edits.
    let expected_trace = vec![
        "SESSION_UPDATED:\"PLANNING\":25",
        "AGENTS_UPDATED:\"PLANNING\":40:used=0:prompt=0",
        "MESSAGE_ADDED:\"EXECUTION_FEEDBACK\":streaming=true:content=\"\"",
        "PTY_DATA:reset=true:data=\"\\u{1b}[36m[AgentOffice 主控]\\u{1b}[0m Claude 正在直接响应...\\r\\n\\r\\n\"",
        "AGENTS_UPDATED:\"PLANNING\":40:used=642:prompt=642",
        "PTY_DATA:reset=false:data=\"录像基线回答\\r\\n\"",
        "MESSAGE_STREAM_DELTA:delta=\"录像基线回答\":content=\"录像基线回答\"",
        "AGENTS_UPDATED:\"PLANNING\":40:used=652:prompt=642",
        "PTY_DATA:reset=false:data=\"\\r\\n\\u{1b}[32m[主控流式输出完成]\\u{1b}[0m\\r\\n\"",
        "MESSAGE_UPDATED:\"EXECUTION_FEEDBACK\":streaming=false:content=\"录像基线回答\"",
        "SESSION_UPDATED:\"COMPLETED\":100",
        "AGENTS_UPDATED:\"IDLE\":0:used=652:prompt=642",
    ];
    assert_eq!(trace, expected_trace, "happy-path event & terminal sequence must match be7a1cfc baseline");
    assert_eq!(
        terminal_text,
        "\u{1b}[36m[AgentOffice 主控]\u{1b}[0m Claude 正在直接响应...\r\n\r\n录像基线回答\r\n\r\n\u{1b}[32m[主控流式输出完成]\u{1b}[0m\r\n"
    );
    assert_eq!(sess["planStatus"], json!("COMPLETED"));
    assert_eq!(sess["progress"], json!(100));
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["type"], json!("EXECUTION_FEEDBACK"));
    assert_eq!(msgs[0]["content"], json!("录像基线回答"));
    assert_eq!(claude_disk["modelId"], json!("claude-sonnet-4-20250514"));
    // The `be7a1cfc` recording read disk before the 300 ms delayed write landed, capturing the
    // intermediate prompt-only snapshot (642/0). After waiting for the planned write above, the
    // persisted file holds the true final totals matching the event stream (`used=652:prompt=642`).
    assert_eq!(claude_disk["usedTokens"], json!(652));
    assert_eq!(claude_disk["promptTokens"], json!(642));
    assert_eq!(claude_disk["completionTokens"], json!(10));
    assert_eq!(claude_disk["source"], json!("cli-config"));
}

/// Wide protection rules (Invariant 甲):
/// - Non-12-hex directories under `local/` return `None` (no `.cli.lock`).
/// - Non-`mirror` directories under `local/<12-hex>/` (root `<id>`, `mirror.partial-*`, `history/wb-1`) DO take `.cli.lock`.
/// - Non-existent paths fall back to lexical normalization and STILL match (including case-insensitive
///   comparison on case-insensitive volumes).
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_wide_protection_rules_non_hex_non_mirror_nonexistent_and_case() {
    let mut w = world("acc-r9-wide").await;
    let user = util::test_dir("acc-r9-wide-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);

    // 1. Folders under `local/` whose name is NOT a 12-hex project id -> `None`.
    let non_ids = [
        w.data.join("local"),
        w.data.join("local").join("notes"),
        w.data.join("local").join(format!("{id}.deleting")),
        w.data.join("local").join(format!("{id}0")),
        w.data.join("local").join("0123456789az"),
        w.data.join("worktrees").join("s1").join("t1"),
    ];
    for p in &non_ids {
        assert!(killed_locks::copy_to_protect(&w.data, p).is_none(), "non-project-id path {} must NOT match copy_to_protect", p.display());
    }

    // 2. Paths under `local/<id>/` outside `mirror` (base itself, staging `mirror.partial-*`,
    //    `history/wb-1`) MUST match and acquire `.cli.lock`.
    let staging = base.join("mirror.partial-1234abcd");
    let hist = base.join("history").join("wb-1");
    fs::create_dir_all(&staging).unwrap();
    fs::create_dir_all(&hist).unwrap();
    for p in [&base, &staging, &hist] {
        let g = killed_locks::hold_direct_cli_in(&w.data, p)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("path under local/<id>/ {} must acquire .cli.lock", p.display()));
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "OS .cli.lock must be held for {}", p.display());
        drop(g);
    }

    // 3. Non-existent paths fall back to lexical normalization (resolving `..`) and STILL match,
    //    including `..` entering `local/<id>/` from a sibling directory (`<data>/other/../local/<id>/mirror`).
    let missing_sub = base.join("mirror").join("does-not-exist").join("nested");
    let missing_dotdot = w.data.join("other-missing").join("..").join("local").join(&id).join("mirror").join("does-not-exist");
    let existing_sibling = w.data.join("sibling-dir");
    fs::create_dir_all(&existing_sibling).unwrap();
    let existing_dotdot = existing_sibling.join("..").join("local").join(&id).join("mirror");
    assert_eq!(killed_locks::copy_to_protect(&w.data, &missing_sub).map(|(_, i)| i), Some(id.clone()));
    assert_eq!(killed_locks::copy_to_protect(&w.data, &missing_dotdot).map(|(_, i)| i), Some(id.clone()));
    assert_eq!(killed_locks::copy_to_protect(&w.data, &existing_dotdot).map(|(_, i)| i), Some(id.clone()));

    // 3b. Blind-spot M7 guard: a directory junction/symlink pointing into the copy, followed by a
    //     NON-EXISTENT subdirectory (`<link>/does-not-exist/deep`), MUST still resolve through the
    //     longest existing ancestor in `resolve_for_protection` and acquire `.cli.lock`.
    let link_parent = util::test_dir("acc-r9-wide-m7-link");
    let link_to_mirror = link_parent.join("to-mirror");
    make_dir_link(&link_to_mirror, &base.join("mirror"));
    let link_missing_sub = link_to_mirror.join("does-not-exist").join("deep");
    assert_eq!(
        killed_locks::copy_to_protect(&w.data, &link_missing_sub).map(|(_, i)| i),
        Some(id.clone()),
        "M7: non-existent subdir through directory link must resolve longest existing ancestor and match"
    );
    let g_m7 = killed_locks::hold_direct_cli_in(&w.data, &link_missing_sub)
        .await
        .unwrap()
        .expect("M7: hold_direct_cli_in must acquire .cli.lock for <link>/does-not-exist/deep");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "M7: OS .cli.lock must be held for <link>/does-not-exist/deep");
    drop(g_m7);
    #[cfg(windows)]
    let _ = fs::remove_dir(&link_to_mirror);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&link_to_mirror);

    // 4. Case-insensitive volume check on a non-existent copy id (whose `LOCAL/<UPPER_ID>` does not
    //    exist on disk so `realpath` cannot lowercase it for us):
    //    `LOCAL` + uppercase hex ID must match when `volume_ignores_case(&w.data)` is true.
    let upper_missing = w.data.join("LOCAL").join("ABCDEF012345").join("MIRROR").join("sub");
    if crate::local::writeback::volume_ignores_case(&w.data) {
        assert_eq!(
            killed_locks::copy_to_protect(&w.data, &upper_missing).map(|(_, i)| i),
            Some("abcdef012345".into()),
            "case-insensitive volume must match non-existent LOCAL/ABCDEF012345/MIRROR/sub"
        );
    }
    // Also directly test `match_copy_under_data_dir` for both case modes.
    let fake_data = PathBuf::from("/data");
    let fake_upper = PathBuf::from("/DATA/LOCAL/0123456789AB/MIRROR/sub");
    assert_eq!(killed_locks::match_copy_under_data_dir(&fake_data, &fake_upper, true), Some("0123456789ab".into()));
    assert_eq!(killed_locks::match_copy_under_data_dir(&fake_data, &fake_upper, false), None);
}

/// Invariant 乙 guard: orphan recognition & cleanup (`mirror_base`, `prepare_before_git`,
/// `clear_orphan_locks`, `record_orphan_after_kill`) MUST remain strictly narrow and NEVER match
/// subdirectories, `..`, case variants, directory links, unregistered IDs, or `mirror.partial-*`.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_narrow_cleanup_invariant_yi_rejects_wide_paths() {
    let mut w = world("acc-r9-yi").await;
    let user = util::test_dir("acc-r9-yi-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let sub = mirror.join("sub");
    let staging = base.join("mirror.partial-abcd1234");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(staging.join(".git")).unwrap();

    let link_parent = util::test_dir("acc-r9-yi-link");
    let link_to_mirror = link_parent.join("mirror-link");
    make_dir_link(&link_to_mirror, &mirror);

    // Plant a corrupt record file in `base`; narrow paths MUST NOT touch it.
    let rec_path = base.join(LOCK_RECORD_FILE);
    let corrupt = b"{must-not-be-touched-by-narrow-reject}";
    fs::write(&rec_path, corrupt).unwrap();

    #[allow(unused_mut)]
    let mut wide_only_paths = vec![sub.clone(), mirror.join("..").join("mirror"), link_to_mirror.clone(), staging.clone(), base.clone()];
    #[cfg(any(windows, target_os = "macos"))]
    {
        wide_only_paths.push(w.data.join("local").join(&id).join("MIRROR"));
        wide_only_paths.push(w.data.join("LOCAL").join(&id).join("mirror"));
    }

    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        for p in &wide_only_paths {
            assert!(killed_locks::mirror_base(p).is_none(), "Invariant 乙: narrow mirror_base MUST reject {}", p.display());
            assert!(killed_locks::prepare_before_git(p).is_none(), "Invariant 乙: prepare_before_git MUST reject {}", p.display());
            killed_locks::clear_orphan_locks(p);
            assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Invariant 乙: clear_orphan_locks touched record for {}", p.display());
        }

        // Unregistered ID must also be rejected by narrow `prepare_before_git` / `clear_orphan_locks`.
        killed_locks::forget_registered_project(&id, Some(&mirror));
        assert!(killed_locks::prepare_before_git(&mirror).is_none(), "Invariant 乙: unregistered id must be rejected");
        killed_locks::clear_orphan_locks(&mirror);
        assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Invariant 乙: unregistered id must not clear record");
        killed_locks::note_registered_project(&w.data, &id);
    }

    let _ = fs::remove_file(&rec_path);
    #[cfg(windows)]
    let _ = fs::remove_dir(&link_to_mirror);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&link_to_mirror);
}

/// AM3: `PendingDirectCliGuard::into_guard` MUST consume `base_key` with `take()` so that:
/// - before `hold_direct_cli`: `(active == 0, epoch == e0)`
/// - while `DirectCliGuard` is held: `(active == 1, epoch == e0 + 1)` (NOT 0 / e0+2)
/// - after `DirectCliGuard` is dropped: `(active == 0, epoch == e0 + 2)`
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_am3_into_guard_active_and_epoch_exact() {
    let mut w = world("acc-r9-am3").await;
    let user = util::test_dir("acc-r9-am3-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");

    let (active0, epoch0) = killed_locks::direct_cli_state_for_test(&w.data, &id);
    assert_eq!(active0, 0);

    let guard = killed_locks::hold_direct_cli(&mirror).await.unwrap().expect("must acquire DirectCliGuard");
    let (active_held, epoch_held) = killed_locks::direct_cli_state_for_test(&w.data, &id);
    assert_eq!(active_held, 1, "AM3: active count MUST be exactly 1 while DirectCliGuard is held");
    assert_eq!(
        epoch_held,
        epoch0 + 1,
        "AM3: epoch MUST advance by exactly 1 on acquire (not double-bumped by PendingDirectCliGuard::drop)"
    );

    drop(guard);
    let (active_after, epoch_after) = killed_locks::direct_cli_state_for_test(&w.data, &id);
    assert_eq!(active_after, 0, "AM3: active count MUST return to 0 after DirectCliGuard is dropped");
    assert_eq!(epoch_after, epoch0 + 2, "AM3: epoch MUST advance by exactly 1 on drop");
}

/// AM7: Pin the exact user-facing Chinese failure message in ONE place.
#[test]
fn acc_r9_am7_exact_user_message_literal() {
    assert_eq!(
        DIRECT_CLI_LOCK_FAILED_MESSAGE,
        "程序没能锁住自己保存的那一份，为了不碰坏它，这次没有开始。多半是别的程序正占着程序数据目录里的文件，请稍后再发一次；如果一直这样，请查看程序日志。"
    );
}

/// AM8: Pause `hold_direct_cli` inside `test_cli_shared_attempt` AFTER `DIRECT_CLI_STATE.active`
/// has been incremented to 1, and BEFORE `cli_shared_once` opens/locks `<project>.cli.lock`.
/// At that exact instant OS `.cli.lock` is FREE (`try_no_cli` succeeds), so ONLY the in-process
/// `active > 0` check in `exclusive_control_gen` prevents orphan cleanup and recognition.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_am8_active_count_blocks_cleanup_and_recognition_while_file_lock_free() {
    let mut w = world("acc-r9-am8").await;
    let user = util::test_dir("acc-r9-am8-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(Some(release_rx));
    let _hook = lock::test_cli_shared_attempt::arm(&w.data, &id, move |attempt| {
        if attempt == 0 {
            let _ = entered_tx.send(());
            if let Some(rx) = release_rx.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
        }
    });

    // Take `pre` before `hold_direct_cli` starts, while holding exclusive project lock.
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();

    let mirror_bg = mirror.clone();
    let task = tokio::spawn(async move { killed_locks::hold_direct_cli(&mirror_bg).await });

    // Wait deterministically until `hold_direct_cli` is paused inside attempt 0 BEFORE `cli_shared_once`.
    entered_rx.recv_timeout(Duration::from_secs(5)).expect("AM8: hold_direct_cli never entered attempt 0");
    let (active, _) = killed_locks::direct_cli_state_for_test(&w.data, &id);
    assert_eq!(active, 1, "AM8: active must be 1 while paused before cli_shared_once");

    // Prove OS `.cli.lock` is genuinely FREE right now (so `try_no_cli` alone would pass!).
    let probe = lock::try_no_cli(&w.data, &id).unwrap();
    assert!(probe.is_some(), "AM8 precondition: OS .cli.lock must be free while paused before cli_shared_once");
    drop(probe);

    // 1. Cleanup must NOT touch a corrupt record file while `active == 1`.
    let corrupt = b"{am8-corrupt-record-must-stay}";
    fs::write(&rec_path, corrupt).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "AM8: active > 0 must block clear_orphan_locks even when OS .cli.lock is free");
    fs::remove_file(&rec_path).unwrap();

    // 2. Recognition must NOT record `index.lock` while `active == 1`.
    fs::write(&index_lock, b"am8-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!rec_path.exists(), "AM8: active > 0 must block record_orphan_after_kill even when OS .cli.lock is free");
    fs::remove_file(&index_lock).unwrap();

    // Release the paused `hold_direct_cli` and clean up.
    let _ = release_tx.send(());
    let guard = task.await.unwrap().unwrap().expect("AM8: hold_direct_cli must succeed after release");
    drop(guard);
}

/// Invariant 丙 for `compact::fast_inference`: when `.cli.lock` cannot be acquired, memory quota
/// and `quota-usage.json` on disk remain byte-for-byte identical.
#[tokio::test(flavor = "multi_thread")]
async fn acc_r9_compact_lock_failure_records_zero_quota_and_disk_unchanged() {
    let mut w = world("acc-r9-compact-quota").await;
    let user = util::test_dir("acc-r9-compact-quota-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    let cli_dir = util::test_dir("acc-r9-compact-quota-cli");
    let ran_marker = cli_dir.join("compact-ran.marker");
    let script = format!(
        "fs.writeFileSync({}, 'ran'); say('## 摘要\\n不应运行');",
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
    *w.state.cli_store.write().unwrap() = vec![cli];

    // Seed some existing quota first so `quota-usage.json` exists and we prove existing bytes stay untouched.
    let _ = w.state.quotas.record_prompt("claude", "seed prompt before lock failure", Some("claude-sonnet-4-20250514"));
    let quota_file = w.data.join("quota-usage.json");
    let mem_before = w.state.quotas.quota("claude");
    let disk_before = fs::read(&quota_file).unwrap();

    // Block `<project>.cli.lock` alone so `hold_direct_cli_in` fails: the compaction takes `<project>.reading.lock` in the
    // same folder first, and must get as far as the lock this is about.
    let cli_lock = w.data.join("local-locks").join(format!("{id}.cli.lock"));
    let _ = fs::remove_file(&cli_lock);
    fs::create_dir_all(&cli_lock).unwrap();

    let res = crate::orchestrator::compact::fast_inference(
        &w.state,
        "s-compact-quota",
        &mirror_str,
        "claude",
        ("system prompt", "user prompt that must not be metered on lock failure"),
        false,
    )
    .await;
    assert!(res.is_none(), "compact::fast_inference must return None on .cli.lock failure");
    assert!(!ran_marker.exists(), "compact CLI must not start on .cli.lock failure");
    assert_eq!(w.state.quotas.quota("claude"), mem_before, "Invariant 丙 (compact): in-memory quota must stay identical");
    assert_eq!(fs::read(&quota_file).unwrap(), disk_before, "Invariant 丙 (compact): quota-usage.json must stay byte-for-byte identical");

    let _ = fs::remove_dir(&cli_lock);
}
