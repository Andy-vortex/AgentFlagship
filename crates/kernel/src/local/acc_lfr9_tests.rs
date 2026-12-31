//! Independent acceptance verification tests for ACCLFR9 (LFLOCKR9 @ aaaebe8e).

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE};
use super::super::lock;
use super::super::routes::tests::world;
use super::{make_dir_link, put};
use crate::orchestrator::direct::{self, Ask, CliUsage, Live, Outcome};
use crate::{repo, util};

/// Q1: Data directory accessed via a directory junction (Windows `mklink /J`) / symlink (Unix):
/// 1) Cross-process lock file parity: `lock::cli_shared(&resolved_data_dir, id)` vs
///    `lock::try_no_cli(&junc_data_dir, id)` open the exact same OS file and mutually exclude.
/// 2) In-process `DIRECT_CLI_STATE` key parity in the AM8 window (`active == 1`, OS `.cli.lock`
///    free): registration and lookup both go through `direct_cli_key`, so the running CLI is seen
///    whichever way the data directory is spelled (they used to differ here, hence the name).
///    Verifies that `clear_orphan_locks` / `record_orphan_after_kill` stay safe on both paths.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lfr9_q1_junction_data_dir_key_mismatch_and_lock_file_parity() {
    let mut w = world("acc-lfr9-q1").await;
    let user = util::test_dir("acc-lfr9-q1-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();

    let junc_parent = util::test_dir("acc-lfr9-q1-junc");
    let junc_data = junc_parent.join("data-junc");
    make_dir_link(&junc_data, &w.data);

    // Register the junction data_dir (mirrors `db::open_database(&junc_data)` -> `register_data_dir`).
    killed_locks::note_registered_project(&junc_data, &id);

    let mirror_real = w.data.join("local").join(&id).join("mirror");
    let mirror_junc = junc_data.join("local").join(&id).join("mirror");
    let base_real = w.data.join("local").join(&id);
    let rec_path = base_real.join(LOCK_RECORD_FILE);
    let index_lock = mirror_real.join(".git").join("index.lock");

    // 1. Cross-process lock file parity: acquiring via `junc_data` blocks `try_no_cli` via BOTH
    //    `junc_data` and `w.data`, and releasing frees both.
    let g = killed_locks::hold_direct_cli_in(&junc_data, &mirror_junc)
        .await
        .unwrap()
        .expect("Q1: hold_direct_cli_in via junction data_dir must acquire guard");
    assert!(lock::try_no_cli(&junc_data, &id).unwrap().is_none(), "Q1: try_no_cli(&junc_data) must see lock held by resolved_data_dir");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "Q1: try_no_cli(&w.data) must see lock held by resolved_data_dir");
    drop(g);
    assert!(lock::try_no_cli(&junc_data, &id).unwrap().is_some(), "Q1: try_no_cli(&junc_data) must be free after drop");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "Q1: try_no_cli(&w.data) must be free after drop");

    // 2. AM8 window (`active == 1`, OS `.cli.lock` still FREE) when `hold_direct_cli_in` is called
    //    with `junc_data`: check `DIRECT_CLI_STATE` visibility from `mirror_real` vs `mirror_junc`.
    let epoch_real_before = killed_locks::direct_cli_epoch_for_test(&mirror_real);
    let epoch_junc_before = killed_locks::direct_cli_epoch_for_test(&mirror_junc);

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(Some(release_rx));
    let _hook = lock::test_cli_shared_attempt::arm(&junc_data, &id, move |attempt| {
        if attempt == 0 {
            let _ = entered_tx.send(());
            if let Some(rx) = release_rx.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
        }
    });

    let _proj_lock = lock::project(&junc_data, &id).unwrap().unwrap();
    let pre_real = killed_locks::prepare_before_git(&mirror_real).unwrap();
    let pre_junc = killed_locks::prepare_before_git(&mirror_junc).unwrap();

    let junc_data_bg = junc_data.clone();
    let mirror_junc_bg = mirror_junc.clone();
    let task = tokio::spawn(async move { killed_locks::hold_direct_cli_in(&junc_data_bg, &mirror_junc_bg).await });

    entered_rx.recv_timeout(Duration::from_secs(5)).expect("Q1: hold_direct_cli_in never entered attempt 0");

    // Prove OS `.cli.lock` is genuinely free right now.
    let probe = lock::try_no_cli(&junc_data, &id).unwrap();
    assert!(probe.is_some(), "Q1 precondition: OS .cli.lock must be free in AM8 window");
    drop(probe);

    let epoch_real_during = killed_locks::direct_cli_epoch_for_test(&mirror_real);
    let epoch_junc_during = killed_locks::direct_cli_epoch_for_test(&mirror_junc);
    println!(
        "Q1_EPOCH_REAL_BEFORE={epoch_real_before} Q1_EPOCH_REAL_DURING={epoch_real_during} \
         Q1_EPOCH_JUNC_BEFORE={epoch_junc_before} Q1_EPOCH_JUNC_DURING={epoch_junc_during}"
    );
    assert_eq!(epoch_junc_before, epoch_real_before, "Q1: unified direct_cli_key must give identical epoch before start");
    assert_eq!(epoch_real_during, epoch_real_before + 1, "Q1: resolved mirror_real sees active CLI epoch");
    assert_eq!(
        epoch_junc_during, epoch_real_during,
        "Q1: unified direct_cli_key must give identical epoch for junction data_dir during active CLI"
    );
    assert_eq!(
        killed_locks::direct_cli_state_for_test(&junc_data, &id),
        (1, epoch_real_during),
        "Q1: junction data_dir must observe active == 1 in DIRECT_CLI_STATE"
    );
    assert!(
        !killed_locks::has_exclusive_control_for_test(&mirror_real),
        "Q1: exclusive_control_gen must return None on mirror_real while active == 1"
    );
    assert!(
        !killed_locks::has_exclusive_control_for_test(&mirror_junc),
        "Q1: exclusive_control_gen must return None on mirror_junc while active == 1 (even before stands_copy)"
    );

    // Check whether cleanup or recognition actually fires on EITHER `mirror_real` or `mirror_junc`:
    // - `mirror_real` is blocked by `active > 0` in `exclusive_control_gen`.
    // - `mirror_junc` is blocked by the same count, and by `stands_copy` as well (`files::stands`
    //   rejects a base that is not its own real path).
    let corrupt = b"{q1-must-stay-untouched}";
    fs::write(&rec_path, corrupt).unwrap();
    killed_locks::clear_orphan_locks(&mirror_real);
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Q1: mirror_real must not clean while active == 1");
    killed_locks::clear_orphan_locks(&mirror_junc);
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Q1: mirror_junc must not clean (guarded by stands_copy)");
    fs::remove_file(&rec_path).unwrap();

    fs::write(&index_lock, b"q1-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror_real, true, true, &pre_real);
    assert!(!rec_path.exists(), "Q1: mirror_real must not record while active == 1");
    killed_locks::record_orphan_after_kill(&mirror_junc, true, true, &pre_junc);
    assert!(!rec_path.exists(), "Q1: mirror_junc must not record (guarded by stands_copy)");
    fs::remove_file(&index_lock).unwrap();

    let _ = release_tx.send(());
    let guard = task.await.unwrap().unwrap().expect("Q1: hold_direct_cli_in must succeed after release");
    drop(guard);

    assert_eq!(
        killed_locks::direct_cli_epoch_for_test(&mirror_junc),
        killed_locks::direct_cli_epoch_for_test(&mirror_real),
        "Q1: epoch must stay identical after guard drop"
    );
    assert!(
        killed_locks::has_exclusive_control_for_test(&mirror_junc),
        "Q1: exclusive_control_gen must succeed once active returns to 0 (stands_copy still rejects cleanup)"
    );

    // Now nothing but `stands_copy` stands between the junction and the copy: the narrow side must
    // still refuse it, while the real path does its work.
    let pre_real = killed_locks::prepare_before_git(&mirror_real).unwrap();
    fs::write(&index_lock, b"q1-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror_junc, true, true, &pre_real);
    assert!(!rec_path.exists(), "Q1: mirror_junc must not record even with no CLI running");
    #[cfg(windows)]
    {
        // The same call on the real path does record (Windows only: elsewhere nothing is recorded in
        // earnest), so the refusal above is about the junction.
        killed_locks::record_orphan_after_kill(&mirror_real, true, true, &pre_real);
        assert!(rec_path.is_file(), "Q1: mirror_real must record once no CLI is running");
    }
    fs::remove_file(&index_lock).unwrap();
    fs::write(&rec_path, corrupt).unwrap();
    killed_locks::clear_orphan_locks(&mirror_junc);
    assert_eq!(fs::read(&rec_path).unwrap(), corrupt, "Q1: mirror_junc must not clean even with no CLI running");
    killed_locks::clear_orphan_locks(&mirror_real);
    assert!(!rec_path.exists(), "Q1: mirror_real drops the unusable record once no CLI is running");

    #[cfg(windows)]
    let _ = fs::remove_dir(&junc_data);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&junc_data);
}

/// Q2: Exhaustive wide-protection attack via `direct::run_cli` (including non-ASCII data dir name
/// with case variant, deep subdir, history/, mirror.partial-*, `..`, trailing separator, `\\?\`,
/// lowercase drive letter, outside junction, junction inside user workspace, non-existent cwd,
/// and paths ABOVE the copy `<data>/local` and `<data>`).
#[tokio::test(flavor = "multi_thread")]
async fn acc_lfr9_q2_wide_protection_all_variants_via_run_cli() {
    let mut w = world("acc-lfr9-q2").await;
    let user = util::test_dir("acc-lfr9-q2-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let deep_sub = mirror.join("a").join("b").join("c");
    let hist = base.join("history").join("wb-42");
    let partial = base.join("mirror.partial-deadbeef");
    fs::create_dir_all(&deep_sub).unwrap();
    fs::create_dir_all(&hist).unwrap();
    fs::create_dir_all(&partial).unwrap();

    // Outside junction pointing into mirror.
    let outside_dir = util::test_dir("acc-lfr9-q2-outlink");
    let outside_link = outside_dir.join("to-mirror");
    make_dir_link(&outside_link, &mirror);

    // Junction INSIDE a user workspace pointing into mirror.
    let user_ws = util::test_dir("acc-lfr9-q2-ws");
    let ws_link = user_ws.join("sneaky-link");
    make_dir_link(&ws_link, &mirror);

    let nonexistent = mirror.join("does-not-exist").join("deep");
    let dotdot_to_base = mirror.join("a").join("..").join("..");
    let trailing_sep = PathBuf::from(format!("{}{}", mirror.display(), std::path::MAIN_SEPARATOR));

    #[allow(unused_mut)]
    let mut variants: Vec<(&str, PathBuf)> = vec![
        ("copy_root", base.clone()),
        ("deep_subdir", deep_sub.clone()),
        ("history", hist.clone()),
        ("mirror_partial", partial.clone()),
        ("dotdot_to_base", dotdot_to_base),
        ("trailing_sep", trailing_sep),
        ("outside_link", outside_link.clone()),
        ("user_ws_link", ws_link.clone()),
        ("nonexistent", nonexistent),
    ];

    #[cfg(windows)]
    {
        variants.push(("verbatim", PathBuf::from(format!(r"\\?\{}", deep_sub.display()))));
        let s = mirror.to_string_lossy();
        if let Some(rest) = s.strip_prefix("C:") {
            variants.push(("lower_drive", PathBuf::from(format!("c:{rest}"))));
        } else if let Some(rest) = s.strip_prefix("D:") {
            variants.push(("lower_drive", PathBuf::from(format!("d:{rest}"))));
        } else if let Some(first) = s.chars().next() {
            let lower = format!("{}{}", first.to_ascii_lowercase(), &s[first.len_utf8()..]);
            variants.push(("lower_drive", PathBuf::from(lower)));
        }
    }

    // 1. Verify every variant acquires OS `.cli.lock` via `hold_direct_cli_in`.
    for (label, path) in &variants {
        let g = killed_locks::hold_direct_cli_in(&w.data, path)
            .await
            .unwrap_or_else(|e| panic!("Q2 ({label}): unexpected error: {e:?}"))
            .unwrap_or_else(|| panic!("Q2 ({label}): must match copy_to_protect for {}", path.display()));
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "Q2 ({label}): OS .cli.lock must be held");
        drop(g);
    }

    // 2. Non-ASCII data dir name with case variant on case-insensitive volumes (`数据目录-Äöü` vs `数据目录-äöü`).
    let non_ascii_root = util::test_dir("acc-lfr9-q2-nonascii");
    let non_ascii_data = non_ascii_root.join("数据目录-Äöü");
    let non_ascii_id = "abcdef012345";
    let non_ascii_mirror = non_ascii_data.join("local").join(non_ascii_id).join("mirror").join("sub");
    fs::create_dir_all(&non_ascii_mirror).unwrap();
    let non_ascii_case_variant = non_ascii_root.join("数据目录-äöü").join("LOCAL").join("ABCDEF012345").join("MIRROR").join("sub");
    if crate::local::writeback::volume_ignores_case(&non_ascii_data) {
        let got = killed_locks::copy_to_protect(&non_ascii_data, &non_ascii_case_variant);
        assert_eq!(
            got.as_ref().map(|(_, i)| i.as_str()),
            Some(non_ascii_id),
            "Q2 (non-ASCII case variant): must match on case-insensitive volume"
        );
    }

    // 3. Paths ABOVE the copy (`<data>/local` and `<data>`) do NOT match `copy_to_protect`.
    assert!(killed_locks::copy_to_protect(&w.data, &w.data.join("local")).is_none(), "<data>/local must return None");
    assert!(killed_locks::copy_to_protect(&w.data, &w.data).is_none(), "<data> itself must return None");

    // 4. Verify via real `direct::run_cli` entry that when `local-locks` is blocked, EVERY key
    //    variant refuses to start the CLI (stand-in never runs).
    let locks_dir = w.data.join("local-locks");
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"q2-block-locks").unwrap();

    let cli_dir = util::test_dir("acc-lfr9-q2-cli");
    let ran_marker = cli_dir.join("q2-ran.marker");
    let script =
        format!("fs.writeFileSync({}, 'ran'); say('ok');", serde_json::to_string(&ran_marker.to_string_lossy().into_owned()).unwrap(),);
    let exe = direct::stdin_tests::stand_in(&cli_dir, "claude", &script);

    // Pick representative variants for full 40-retry `run_cli` verification (keep runtime bounded).
    for (label, path) in [("copy_root", &base), ("history", &hist), ("mirror_partial", &partial), ("user_ws_link", &ws_link)] {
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
        let mut live = Live::quiet(&w.state, "s-q2");
        let out = direct::run_cli(&w.state, "claude", &exe.to_string_lossy(), vec!["-p".into(), "hi".into()], &mut live, &usage).await;
        assert!(out.is_none(), "Q2 ({label}): run_cli must return None when locks dir blocked");
        assert!(!ran_marker.exists(), "Q2 ({label}): CLI must NOT start without .cli.lock");
    }

    let _ = fs::remove_file(&locks_dir);
    #[cfg(windows)]
    {
        let _ = fs::remove_dir(&outside_link);
        let _ = fs::remove_dir(&ws_link);
    }
    #[cfg(not(windows))]
    {
        let _ = fs::remove_file(&outside_link);
        let _ = fs::remove_file(&ws_link);
    }
}

/// Q4: `KNOWN_DATA_DIRS` isolation across two `data_dir`s in the same process (even with identical
/// 12-hex project IDs) and empty-set behavior after `reset_for_restart_test`.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lfr9_q4_known_data_dirs_multi_dir_and_empty_isolation() {
    let dir_a = util::test_dir("acc-lfr9-q4-a");
    let dir_b = util::test_dir("acc-lfr9-q4-b");
    let same_id = "112233445566";
    let mirror_a = dir_a.join("local").join(same_id).join("mirror");
    let mirror_b = dir_b.join("local").join(same_id).join("mirror");
    fs::create_dir_all(&mirror_a).unwrap();
    fs::create_dir_all(&mirror_b).unwrap();

    // Register both data_dirs in KNOWN_DATA_DIRS.
    killed_locks::note_registered_project(&dir_a, same_id);
    killed_locks::note_registered_project(&dir_b, same_id);

    // 1-arg `hold_direct_cli(&mirror_a)` must lock ONLY `dir_a`'s `.cli.lock`, NOT `dir_b`'s.
    let g_a = killed_locks::hold_direct_cli(&mirror_a).await.unwrap().expect("Q4: mirror_a must acquire guard");
    assert!(lock::try_no_cli(&dir_a, same_id).unwrap().is_none(), "Q4: dir_a .cli.lock must be held");
    assert!(lock::try_no_cli(&dir_b, same_id).unwrap().is_some(), "Q4: dir_b .cli.lock must NOT be affected by dir_a");
    drop(g_a);

    // After removing `dir_a` from KNOWN_DATA_DIRS, 1-arg `hold_direct_cli` returns `Ok(None)`,
    // whereas 2-arg `hold_direct_cli_in(&dir_a, &mirror_a)` STILL protects `mirror_a`.
    killed_locks::reset_for_restart_test(&dir_a);
    assert!(
        killed_locks::hold_direct_cli(&mirror_a).await.unwrap().is_none(),
        "Q4: 1-arg hold_direct_cli returns Ok(None) when data_dir is not in KNOWN_DATA_DIRS"
    );
    let g_a2 = killed_locks::hold_direct_cli_in(&dir_a, &mirror_a)
        .await
        .unwrap()
        .expect("Q4: 2-arg hold_direct_cli_in must still protect even when KNOWN_DATA_DIRS lacks dir_a");
    assert!(lock::try_no_cli(&dir_a, same_id).unwrap().is_none());
    drop(g_a2);

    killed_locks::reset_for_restart_test(&dir_b);
}

/// Q5:
/// a) Two additional recordings beyond the implementer's single happy-path recording:
///    1. Streaming output in two writes (`第一段` + `第二段`) — verify event order, whole text & quota.
///    2. Lock acquired, quota metered, then CLI spawn fails (missing exe) — verify identical to
///       pre-fix `a851c625` (prompt quota metered once, falls back to `Outcome::Plan`).
/// c) Non-copy cwd (`hold_direct_cli_in` returns `Ok(None)`) — prompt quota metered exactly once.
/// d) `compact::fast_inference` happy path on copy cwd & non-copy cwd — metered exactly once each.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lfr9_q5_recording_multichunk_spawn_fail_and_non_copy_cwd() {
    let mut w = world("acc-lfr9-q5").await;
    let user = util::test_dir("acc-lfr9-q5-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let mirror_str = mirror.to_string_lossy().into_owned();

    // --- Recording 1: Multi-chunk streaming output ---
    let cli_dir = util::test_dir("acc-lfr9-q5-cli");
    let stream_script = r#"
        fs.writeSync(1, JSON.stringify({type:'stream_event', event:{type:'content_block_delta', delta:{type:'text_delta', text:'第一段'}}}) + '\n');
        fs.writeSync(1, JSON.stringify({type:'stream_event', event:{type:'content_block_delta', delta:{type:'text_delta', text:'第二段'}}}) + '\n');
        fs.writeSync(1, JSON.stringify({type:'result', subtype:'success', is_error:false, result:'第一段第二段'}) + '\n');
    "#;
    let exe_stream = direct::stdin_tests::stand_in(&cli_dir, "claude", stream_script);
    let cli_stream = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe_stream,
    });
    *w.state.cli_store.write().unwrap() = vec![cli_stream.clone()];
    let ws1 = mirror_str.clone();
    let s1 = w
        .state
        .db
        .call(move |conn| {
            repo::create_session(
                conn,
                repo::NewSession {
                    title: Some("q5-stream".into()),
                    workspace_path: Some(ws1.clone()),
                    supervisor_agent_id: Some("claude".into()),
                    require_plan_approval: Some(true),
                },
                &ws1,
                "claude",
            )
        })
        .await
        .unwrap();
    let sid1 = s1["id"].as_str().unwrap().to_string();

    let mut events1 = w.state.hub.tap_for_test();
    let agents1 = [cli_stream];
    let policy = json!({});
    let out1 = direct::reply(
        &w.state,
        Ask {
            session_id: &sid1,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents1,
            goal: "分两段回答",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await
    .unwrap();
    assert!(matches!(out1, Outcome::Answered));

    let mut trace1 = Vec::new();
    let mut streamed = String::new();
    while let Ok(ev) = events1.try_recv() {
        let kind = ev["type"].as_str().unwrap_or_default();
        match kind {
            "SESSION_UPDATED" => trace1.push(format!("SESSION:{}", ev["session"]["planStatus"])),
            "AGENTS_UPDATED" => {
                let sup = ev["agents"].as_array().and_then(|a| a.iter().find(|x| x["id"] == "claude")).cloned().unwrap_or(Value::Null);
                let used = sup["quota"]["usedTokens"].as_u64().unwrap_or(0);
                let prompt = sup["quota"]["promptTokens"].as_u64().unwrap_or(0);
                trace1.push(format!("AGENTS:{}:used={used}:prompt={prompt}", sup["status"]));
            }
            "MESSAGE_ADDED" => trace1.push(format!("MSG_ADD:streaming={}", ev["message"]["streaming"])),
            "MESSAGE_STREAM_DELTA" => {
                streamed.push_str(ev["delta"].as_str().unwrap());
                trace1.push(format!("DELTA:{}", ev["delta"]));
            }
            "MESSAGE_UPDATED" => trace1.push(format!("MSG_UPD:streaming={}:{}", ev["message"]["streaming"], ev["message"]["content"])),
            "PTY_DATA" => trace1.push(format!("PTY:reset={}", ev["reset"].as_bool().unwrap_or(false))),
            other => trace1.push(format!("OTHER:{other}")),
        }
    }
    // Prompt metering (`AGENTS:"PLANNING":used=640:prompt=640`) must appear right after `PTY:reset=true`
    // and BEFORE the first streamed text. How many deltas the two writes arrive in is up to the
    // system's pipe (macOS often hands over both in one read), so only the text put together counts.
    let idx_pty_reset = trace1.iter().position(|t| t == "PTY:reset=true").expect("must have PTY reset");
    let idx_meter = trace1
        .iter()
        .position(|t| t.starts_with("AGENTS:\"PLANNING\":used=") && !t.contains("used=0:"))
        .expect("must have metered AGENTS_UPDATED");
    let idx_first_delta = trace1.iter().position(|t| t.starts_with("DELTA:")).expect("must have a delta");
    assert_eq!(streamed, "第一段第二段", "Q5 multi-chunk text: {trace1:?}");
    assert!(idx_pty_reset < idx_meter && idx_meter < idx_first_delta, "Q5 multi-chunk order: {trace1:?}");
    let used_after_stream = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    assert!(used_after_stream > 0, "prompt tokens must be metered once");

    // --- Recording 2: Lock acquired, quota metered, then CLI spawn fails (missing executable) ---
    let cli_missing = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": cli_dir.join("definitely-missing-exe-12345.cmd"),
    });
    *w.state.cli_store.write().unwrap() = vec![cli_missing.clone()];
    let prompt_before_spawn_fail = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    let mut events2 = w.state.hub.tap_for_test();
    let agents2 = [cli_missing];
    let out2 = direct::reply(
        &w.state,
        Ask {
            session_id: &sid1,
            workspace: &mirror_str,
            supervisor: "claude",
            agents: &agents2,
            goal: "启动失败测试",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await
    .unwrap();
    assert!(matches!(out2, Outcome::Plan(_)), "Q5 spawn fail must fall back to Outcome::Plan");
    let prompt_after_spawn_fail = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    assert!(
        prompt_after_spawn_fail > prompt_before_spawn_fail,
        "Q5e: when lock is acquired and spawn fails afterward, prompt quota is still metered once (matching a851c625)"
    );
    let mut trace2 = Vec::new();
    while let Ok(ev) = events2.try_recv() {
        trace2.push(ev["type"].as_str().unwrap_or_default().to_string());
    }
    assert_eq!(
        trace2,
        vec![
            "SESSION_UPDATED",
            "AGENTS_UPDATED",
            "MESSAGE_ADDED",
            "PTY_DATA",
            "AGENTS_UPDATED",
            "AGENTS_UPDATED",
            "PTY_DATA",
            "MESSAGE_UPDATED",
        ],
        "Q5 spawn-fail event sequence must match pre-fix a851c625"
    );

    // --- Q5c: Non-copy cwd (`hold_direct_cli_in` returns `Ok(None)`) meters quota exactly once ---
    let plain_dir = util::test_dir("acc-lfr9-q5-plain");
    let plain_str = plain_dir.to_string_lossy().into_owned();
    let cli_ok = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe_stream,
    });
    *w.state.cli_store.write().unwrap() = vec![cli_ok.clone()];
    let agents3 = [cli_ok];
    let before_plain = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    let out3 = direct::reply(
        &w.state,
        Ask {
            session_id: &sid1,
            workspace: &plain_str,
            supervisor: "claude",
            agents: &agents3,
            goal: "普通目录回答",
            said_by: None,
            unattended: false,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        },
    )
    .await
    .unwrap();
    assert!(matches!(out3, Outcome::Answered));
    let after_plain = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    let delta_plain = after_plain - before_plain;
    // Compare against the exact same prompt's single-metering delta (~640 tokens, certainly < 1000, not doubled ~1280).
    assert!(delta_plain > 500 && delta_plain < 900, "Q5c: non-copy cwd must meter prompt exactly once, got delta={delta_plain}");

    // --- Q5d: `compact::fast_inference` happy path on copy cwd and non-copy cwd ---
    let exe_compact = direct::stdin_tests::stand_in(&cli_dir, "claude", "say('## 目标\\n压缩精炼结果超过二十四个字符的摘要');");
    let cli_compact = json!({
        "id": "claude",
        "name": "claude",
        "displayName": "Claude",
        "kind": "cli",
        "installed": true,
        "executablePath": exe_compact,
    });
    *w.state.cli_store.write().unwrap() = vec![cli_compact];
    let before_c1 = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    let c1 =
        crate::orchestrator::compact::fast_inference(&w.state, &sid1, &mirror_str, "claude", ("sys", "compact copy prompt"), false).await;
    assert!(c1.is_some(), "Q5d: compact::fast_inference on copy cwd must succeed");
    let after_c1 = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    assert!(after_c1 > before_c1, "Q5d: compact::fast_inference on copy cwd must meter prompt once");

    let c2 =
        crate::orchestrator::compact::fast_inference(&w.state, &sid1, &plain_str, "claude", ("sys", "compact copy prompt"), false).await;
    assert!(c2.is_some(), "Q5d: compact::fast_inference on non-copy cwd must succeed");
    let after_c2 = w.state.quotas.quota("claude").unwrap()["promptTokens"].as_u64().unwrap();
    assert_eq!(after_c2 - after_c1, after_c1 - before_c1, "Q5d: compact metering delta must be identical on copy vs non-copy cwd");
}
