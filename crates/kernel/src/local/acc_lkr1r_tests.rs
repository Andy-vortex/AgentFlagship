use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::*;
use crate::local::killed_locks;
use crate::local::publish::{self, Landing};
use crate::local::registry::{self, Status};
use crate::local::routes::tests::world;
use crate::orchestrator::dispatch::{DispatchOptions, dispatch};
use crate::orchestrator::local_run_tests::{Fixture, git, task};
use crate::orchestrator::stopping::{self, Asked};
use crate::orchestrator::{approve, recovery_ops, runs, shown};
use crate::org::effective::Way;
use crate::{repo, util};

fn put_file(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

async fn enable_mcp_session(f: &Fixture) {
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [&sid])?)).await.unwrap();
}

async fn call_mention(f: &Fixture, run_id: &str) -> Result<(), String> {
    let mut locked = Map::new();
    locked.insert("t1".into(), json!("codex"));
    let opts = DispatchOptions { run_id: run_id.into(), locked, allow_auto_publish: false, way: Some(Way::Mention), ..Default::default() };
    dispatch(&f.state, &f.session, &[task()], "点名攻击", opts).await
}

async fn call_mcp_dispatch(f: &Fixture) -> Result<Value, String> {
    let args = json!({
        "agent_id": "codex",
        "task_title": "MCP攻击派工",
        "execution_spec": "改 说明.txt",
        "target_files": ["说明.txt"]
    });
    crate::mcp::tools::dispatch_worker(&f.state, &args, &f.session).await.map_err(|e| e.message)
}

async fn cleanup_live_runs(f: &Fixture) {
    for (run, ctl) in f.state.orchestrator.registry().all() {
        let candidate = run.lock().await.integration.clone();
        if let Some(candidate) = candidate {
            let _ = candidate.close(false).await;
        }
        f.state.orchestrator.registry().remove(&ctl.run_id);
    }
}

/// Q1 (最要紧): 跳过刷新的派工 (`hold_or_keep`) 是否连刷新前的 5 类拦截一起跳过了？
/// 逐个造出 5 种情形，对比“无读方”与“有读方”下 `@成员` 和 MCP `dispatch_worker` 的结局。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q1_skip_sync_bypasses_pre_sync_guards() {
    // 1A & 1B: 已有活跃运行 (Busy::Working) 与 待决定运行 (Busy::Undecided)
    {
        let f = Fixture::new("acc-q1-undecided").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();

        // 先批准一轮，让它处于 RUNNING (Busy::Working)。
        f.card("plan_first", json!({})).await;
        f.approve("plan_first").await.unwrap();

        // 无读方时：@成员 和 MCP 都必须被 Busy::Working 拦下。
        let m_no_reader = call_mention(&f, "run_m_work_noreader").await.unwrap_err();
        assert!(m_no_reader.contains("还有一轮任务没结束"), "mention without reader: {m_no_reader}");
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert!(mcp_no_reader.contains("还有一轮任务没结束"), "mcp without reader: {mcp_no_reader}");

        // 有读方时（不变量 V）：必须与无读方同样拦住，且话逐字相同。
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let m_with_reader = call_mention(&f, "run_m_work_reader").await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention with reader must match without reader word-for-word");
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp with reader must match without reader word-for-word");
        assert_eq!(f.state.orchestrator.registry().all().len(), 1, "no overlapping run may be created on Busy::Working");
        drop(reading);
        f.end().await;
    }

    // 1B: Busy::Undecided (REVIEWED 等用户决定写回/继续/结束)
    {
        let f = Fixture::new("acc-q1-reviewed").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let (_run_id, _run, integration) = prepare_reviewed_run(&f, "plan_undec", "成员版\r\n").await;

        let m_no_reader = call_mention(&f, "run_m_undec_noreader").await.unwrap_err();
        assert!(m_no_reader.contains("还有一轮任务在等你决定"), "mention without reader: {m_no_reader}");
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert!(mcp_no_reader.contains("还有一轮任务在等你决定"), "mcp without reader: {mcp_no_reader}");

        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let m_with_reader = call_mention(&f, "run_m_undec_reader").await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention Busy::Undecided must match word-for-word");
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp Busy::Undecided must match word-for-word");
        drop(reading);
        cleanup_live_runs(&f).await;
        let _ = integration.close(false).await;
        f.end().await;
    }

    // 1C: 上一次写回停在半路（用真实写回在 AfterPlaced(0) 中断 + fail_attempt 使收拾停在半路 -> settle::before_sync 必须拦住）
    {
        let f = Fixture::new("acc-q1-halfwb").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_half", "成员版\r\n").await;
        f.faults(crate::local::writeback::TestHooks {
            crash: Some(crate::local::writeback::CrashPoint::AfterPlaced(0)),
            ..Default::default()
        });
        let half = publish::land(&f.state, &integration, &run, None, async { None }, || false).await;
        assert!(matches!(half, Landing::Waiting(_)), "crash at AfterPlaced(0) leaves open journal");
        // 把 run 标为 cancelled 使 busy() 不拦，专门测 settle::before_sync 的“写回停在半路”拦截。
        let mut ended = f.run(&run_id).await.unwrap();
        ended["cancelled"] = json!(true);
        ended["phase"] = json!("ENDED");
        let rid = run_id.clone();
        f.state.db.call(move |conn| runs::save_run(conn, &rid, &ended)).await.unwrap();
        // 令后续 settle 回滚失败，停在半路。
        f.faults(crate::local::writeback::TestHooks {
            fail_attempt: Some(Arc::new(|_, _| Some(std::io::Error::other("held")))),
            ..Default::default()
        });

        let m_no_reader = call_mention(&f, "run_m_half_noreader").await.unwrap_err();
        assert!(m_no_reader.contains("上一次写回或撤销停在半路") || m_no_reader.contains("半路"), "mention without reader: {m_no_reader}");
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert!(
            mcp_no_reader.contains("上一次写回或撤销停在半路") || mcp_no_reader.contains("半路"),
            "mcp without reader: {mcp_no_reader}"
        );

        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let m_with_reader = call_mention(&f, "run_m_half_reader").await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention half-writeback must match word-for-word");
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp half-writeback must match word-for-word");
        drop(reading);
        f.faults(crate::local::writeback::TestHooks::default());
        cleanup_live_runs(&f).await;
        let _ = integration.close(false).await;
        f.end().await;
    }

    // 1D: 一次撤销的结果还不清楚 (lost::nothing_unknown)
    {
        let f = Fixture::new("acc-q1-lostundo").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let (run_id, mut run, integration) = prepare_reviewed_run(&f, "plan_lost", "成员版\r\n").await;
        run["phase"] = json!("PUBLISHED");
        run["settled"] = json!(true);
        run["writeBack"] = json!({
            "id": "wb-prev",
            "state": "written",
            "undo": { "id": "un-lost", "state": "writing" }
        });
        let rid = run_id.clone();
        f.state.db.call(move |conn| runs::save_run(conn, &rid, &run)).await.unwrap();
        let base = f.mirror.parent().unwrap();
        let undo_jdir = base.join("journal").join("un-lost");
        fs::create_dir_all(&undo_jdir).unwrap();
        fs::write(undo_jdir.join("journal.json"), b"{corrupt-undo-journal").unwrap();

        let m_no_reader = call_mention(&f, "run_m_lost_noreader").await.unwrap_err();
        assert!(m_no_reader.contains("撤销"), "mention without reader: {m_no_reader}");
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert!(mcp_no_reader.contains("撤销"), "mcp without reader: {mcp_no_reader}");

        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let m_with_reader = call_mention(&f, "run_m_lost_reader").await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention unknown-undo must match word-for-word");
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp unknown-undo must match word-for-word");
        drop(reading);
        cleanup_live_runs(&f).await;
        let _ = integration.close(false).await;
        f.end().await;
    }

    // 1E: 用户文件夹不在原来的位置
    {
        let f = Fixture::new("acc-q1-missing").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let moved_to = f.data.join("moved-user-folder");
        fs::rename(&*f.user, &moved_to).unwrap();

        let m_no_reader = call_mention(&f, "run_m_miss_noreader").await.unwrap_err();
        assert!(
            m_no_reader.contains("找不到") || m_no_reader.contains("更新程序里保存的那一份没有成功"),
            "mention without reader: {m_no_reader}"
        );
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert!(
            mcp_no_reader.contains("找不到") || mcp_no_reader.contains("更新程序里保存的那一份没有成功"),
            "mcp without reader: {mcp_no_reader}"
        );

        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let m_with_reader = call_mention(&f, "run_m_miss_reader").await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention missing-folder must match word-for-word");
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp missing-folder must match word-for-word");
        drop(reading);
        let _ = fs::rename(&moved_to, &*f.user);
        f.end().await;
    }

    // 1F: 项目正在被删除 / 已改名清理 (removal::is_renamed) -> 无读方和有读方都会被拦住且话一致
    {
        let f = Fixture::new("acc-q1-deleting").await;
        enable_mcp_session(&f).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let id = project_id_of(&f.mirror);
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let id2 = id.clone();
        f.state.db.call(move |conn| Ok(registry::set_status(conn, &id2, Status::Failed, "正在移除")?)).await.unwrap();

        let m_with_reader = call_mention(&f, "run_m_del_reader").await.unwrap_err();
        let mcp_with_reader = call_mcp_dispatch(&f).await.unwrap_err();
        drop(reading);

        let m_no_reader = call_mention(&f, "run_m_del_noreader").await.unwrap_err();
        let mcp_no_reader = call_mcp_dispatch(&f).await.unwrap_err();
        assert_eq!(m_with_reader, m_no_reader, "mention deleting/failed must match word-for-word");
        assert_eq!(mcp_with_reader, mcp_no_reader, "mcp deleting/failed must match word-for-word");
        f.end().await;
    }
}

/// Q2: “这次派工用的是 … 保存的那一份”写入时机、失败残留、重入与 `last_sync_at` 属实性。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q2_skip_sync_notice_timing_reentry_and_last_sync_at() {
    let f = Fixture::new("acc-q2-notice").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let id = project_id_of(&f.mirror);
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();

    // 2A: last_sync_at == None（从未同步过）时显示“上次导入时”。
    let notice_count = async |state: &Shared, sid: &str| -> Vec<String> {
        let sid = sid.to_string();
        state
            .db
            .call(move |conn| repo::list_messages(conn, &sid))
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m["type"] == "SYSTEM_EVENT" && m["content"].as_str().is_some_and(|c| c.contains("这次派工用的是")))
            .map(|m| m["content"].as_str().unwrap().to_string())
            .collect()
    };

    // 在准备窗口里被停止赶上：Asked 先记录 epoch，再 raise stop，使 registry.insert 返回 None。
    // 不变量 W：没开始就没有这句话，且绝不与 NOT_STARTED 同时出现。
    let asked = Asked::now(&f.state, &f.session);
    f.state.orchestrator.registry().stops.stop(&f.session);
    let stopped_res = stopping::on_behalf(asked, call_mention(&f, "run_q2_stopped")).await;
    assert_eq!(stopped_res.unwrap_err(), stopping::NOT_STARTED);
    assert!(f.run("run_q2_stopped").await.is_none(), "no run created when stopped");
    let notices_after_stop = notice_count(&f.state, &f.session).await;
    assert_eq!(notices_after_stop.len(), 0, "no SYSTEM_EVENT allowed when stop prevented dispatch");

    // 2B: work::mark 失败（把 .git/agentoffice-no-ignores 换成文件夹），派工失败 -> 仍为 0 条！
    let no_ignores = f.mirror.join(".git").join("agentoffice-no-ignores");
    let _ = fs::remove_file(&no_ignores);
    fs::create_dir_all(&no_ignores).unwrap();
    let mark_err = call_mention(&f, "run_q2_stopped").await.unwrap_err();
    assert!(mark_err.contains("没有开始"), "{mark_err}");
    let notices_after_mark_fail = notice_count(&f.state, &f.session).await;
    assert_eq!(notices_after_mark_fail.len(), 0, "no SYSTEM_EVENT allowed when work::mark failed");
    fs::remove_dir_all(&no_ignores).unwrap();

    // 2B-retry: 同一 run_id 失败后重试成功（last_sync_at == None）-> 恰好 1 条，显示“上次导入时”。
    call_mention(&f, "run_q2_stopped").await.unwrap();
    let notices_after_retry_ok = notice_count(&f.state, &f.session).await;
    assert_eq!(notices_after_retry_ok.len(), 1, "retry after failure must emit exactly 1 notice on success");
    assert!(
        notices_after_retry_ok[0].contains("这次派工用的是 上次导入时 程序里保存的那一份"),
        "last_sync_at=None wording: {}",
        notices_after_retry_ok[0]
    );
    // 同 run_id 已在 registry 中重入 -> 不再写第二条。
    call_mention(&f, "run_q2_stopped").await.unwrap();
    assert_eq!(notice_count(&f.state, &f.session).await.len(), 1);

    // 结束第一轮以便开启第二轮测 last_sync_at != None。
    cleanup_live_runs(&f).await;
    let mut r1 = f.run("run_q2_stopped").await.unwrap();
    r1["phase"] = json!("ENDED");
    r1["cancelled"] = json!(true);
    f.state.db.call(move |conn| runs::save_run(conn, "run_q2_stopped", &r1)).await.unwrap();

    // 2C: 记下 last_sync_at 后（如刚导入完 / 同步过），显示本地 YYYY-MM-DD HH:MM，且同 run_id 重入不写重复条。
    let head = f.head().await;
    let now_ms = util::now_ms();
    let id2 = id.clone();
    f.state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            registry::record_outcome(&tx, &id2, &head, true, now_ms).unwrap();
            Ok(tx.commit()?)
        })
        .await
        .unwrap();
    call_mention(&f, "run_q2_ok").await.unwrap();
    let notices_after_ok = notice_count(&f.state, &f.session).await;
    assert_eq!(notices_after_ok.len(), 2);
    assert!(!notices_after_ok[1].contains("上次导入时"), "with last_sync_at set, shows formatted timestamp: {}", notices_after_ok[1]);

    // 同 run_id 已在 registry 中重入 -> 不再写第三条。
    call_mention(&f, "run_q2_ok").await.unwrap();
    assert_eq!(notice_count(&f.state, &f.session).await.len(), 2);

    drop(reading);
    f.end().await;
}

/// Q3: 照旧副本派出去的那一轮，写回时安全吗（冲突不盖用户、未碰文件留用户新内容、删目录不删用户新建文件）。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q3_old_copy_dispatch_writeback_safety_and_parity() {
    let f = Fixture::new("acc-q3-wb").await;
    let user_str = f.user.to_string_lossy().into_owned();
    // 准备初始子目录 sub/old.txt 并刷新进副本。
    put_file(&f.user, "sub/old.txt", b"old-in-sub\n");
    f.card("plan_seed", json!({})).await;
    f.approve("plan_seed").await.unwrap();
    cleanup_live_runs(&f).await;
    let mut seed_run = f.run("run_plan_seed").await.unwrap();
    seed_run["phase"] = json!("ENDED");
    seed_run["cancelled"] = json!(true);
    f.state.db.call(move |conn| runs::save_run(conn, "run_plan_seed", &seed_run)).await.unwrap();

    // 开启读锁，用户在同步之后修改 说明.txt、修改 别的.txt、并在 sub/ 下新建 user_new.txt。
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
    fs::write(f.user.join("说明.txt"), "用户新改A\r\n").unwrap();
    fs::write(f.user.join("别的.txt"), "用户新改B\n").unwrap();
    put_file(&f.user, "sub/user_new.txt", b"user-created-file\n");

    // 照旧副本派工（跳过刷新）。
    call_mention(&f, "run_old_copy").await.unwrap();
    drop(reading);

    let run = f.run("run_old_copy").await.unwrap();
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    // 3A: 成员也改了 说明.txt -> 写回必须报冲突，不盖用户改动。
    fs::write(candidate.join("说明.txt"), "成员改A\r\n").unwrap();
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "member edits A"]).await;
    let sha_a = git(&candidate, &["rev-parse", "HEAD"]).await;

    let prev = {
        let (run_ref, _) = f.state.orchestrator.registry().run("run_old_copy").unwrap();
        let guard = run_ref.lock().await;
        guard.integration.clone().unwrap()
    };
    f.state.orchestrator.registry().remove("run_old_copy");
    let base = crate::orchestrator::git_run::Base {
        workspace: prev.workspace.to_string_lossy().into_owned(),
        repository: prev.repository.clone(),
        original_branch: prev.original_branch.clone(),
        original_sha: prev.original_head.clone(),
    };
    let integration_a =
        Arc::new(crate::orchestrator::git_run::RunIntegration::reconnect(&base, &candidate, &prev.candidate_branch, &sha_a).await.unwrap());
    let mut rev_a = run.clone();
    rev_a["phase"] = json!("REVIEWED");
    rev_a["candidateSha"] = json!(sha_a);
    rev_a["review"] = json!({"sha": sha_a, "checks": [], "passed": true, "reasons": ["ok"]});
    let land_a = publish::land(&f.state, &integration_a, &rev_a, None, async { None }, || false).await;
    match land_a {
        Landing::Waiting(rec) => {
            assert_eq!(rec["state"], "conflict", "must detect conflict on 说明.txt: {rec}");
            let conflicts = rec["conflicts"].as_array().unwrap();
            assert!(conflicts.iter().any(|c| c["path"] == "说明.txt"), "conflicts: {conflicts:?}");
        }
        Landing::Done(rec) => panic!("must NOT overwrite user edit on 说明.txt: {rec}"),
        Landing::NotAllowed(why) => panic!("nobody was asked: {why:?}"),
    }
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "用户新改A\r\n");

    // 3B & 3C: 成员撤回对 说明.txt 的改动（不碰 别的.txt 和 说明.txt），改为删掉 sub/old.txt 并新建 new_by_member.txt。
    git(&candidate, &["reset", "--hard", &prev.original_head]).await;
    fs::remove_file(candidate.join("sub").join("old.txt")).unwrap();
    fs::write(candidate.join("new_by_member.txt"), "member-added\n").unwrap();
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "member deletes sub/old.txt"]).await;
    let sha_b = git(&candidate, &["rev-parse", "HEAD"]).await;
    let integration_b =
        Arc::new(crate::orchestrator::git_run::RunIntegration::reconnect(&base, &candidate, &prev.candidate_branch, &sha_b).await.unwrap());
    let mut rev_b = run.clone();
    rev_b["phase"] = json!("REVIEWED");
    rev_b["candidateSha"] = json!(sha_b);
    rev_b["review"] = json!({"sha": sha_b, "checks": [], "passed": true, "reasons": ["ok"]});
    let land_b = publish::land(&f.state, &integration_b, &rev_b, None, async { None }, || false).await;
    assert!(matches!(land_b, Landing::Done(_)), "non-conflicting writeback must succeed");
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "用户新改A\r\n", "user edit on untouched A preserved");
    assert_eq!(fs::read_to_string(f.user.join("别的.txt")).unwrap(), "用户新改B\n", "user edit on untouched B preserved");
    assert!(!f.user.join("sub/old.txt").exists(), "member deletion applied");
    assert_eq!(
        fs::read_to_string(f.user.join("sub/user_new.txt")).unwrap(),
        "user-created-file\n",
        "user's new file in deleted dir preserved!"
    );
    assert_eq!(fs::read_to_string(f.user.join("new_by_member.txt")).unwrap(), "member-added\n");

    let _ = integration_b.close(false).await;
    f.end().await;
}

/// Q5: 施工方说“无需修改”的 4 行用真实入口 + 新读方种类复验，并验等锁时关程序的行为。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q5_real_entries_blocked_by_other_readers_and_shutdown() {
    // 5a. 批准方案（真实入口 approve::approve）遇 Compact 读方 + 关程序立即退出 wait_no_readers。
    {
        let f = Fixture::new("acc-q5-approve").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        test_hooks::set_readers_wait(&id, Duration::from_millis(120));
        f.card("plan_q5", json!({})).await;
        let shown_digest =
            shown::plan_card(&f.state, &f.session, "plan_q5", None, &Value::Null).await.unwrap()["digest"].as_str().unwrap().to_string();

        let (_folder, compact_reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Compact).await.unwrap();
        let req = json!({"planId": "plan_q5", "revisionCount": 0, "shown": shown_digest});
        let err = approve::approve(&f.state, &f.session, &req).await.unwrap_err();
        assert!(err.message.contains("当前正在整理对话摘要"), "{}", err.message);
        assert_eq!(f.plan("plan_q5").await["status"], "PENDING");

        // 关程序时 wait_no_readers 立即退出，不等满 5 秒。
        test_hooks::clear_readers_wait(&id);
        let waiting_rx = test_hooks::on_wait(&id);
        let st_bg = f.state.clone();
        let folder_bg = user_str.clone();
        let waiter = tokio::spawn(async move { hold(&st_bg, &folder_bg).await });
        waiting_rx.await.unwrap();
        f.state.orchestrator.shut_down();
        let shutdown_err = waiter.await.unwrap().err().expect("shutdown must abort wait_no_readers");
        assert_eq!(shutdown_err, "程序正在退出，没有开始。");

        drop(compact_reading);
        f.end().await;
    }

    // 5b. 真实入口 recovery_ops::confirm(action=publish / action=overwrite) 与 recovery_ops::undo_write_back。
    {
        let f = Fixture::new("acc-q5-recovery").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_q5r", "成员交付版\r\n").await;
        let sha = run["candidateSha"].as_str().unwrap().to_string();
        let rev0 = run["revision"].as_i64().unwrap();

        // 用真实入口 recovery_ops::confirm(action="publish") 遇 CodeIndex 读方被挡：
        let r_for_shown = run.clone();
        let wb_shown = f.state.db.call(move |conn| shown::write_back(conn, &r_for_shown)).await.unwrap();
        test_hooks::set_readers_wait(&id, Duration::from_millis(120));
        let (_folder, idx_reading) = reading_folder_as(&f.state, &user_str, ReaderKind::CodeIndex).await.unwrap();
        let pub_req = json!({
            "action": "publish",
            "revision": rev0,
            "expectedSha": sha,
            "idempotencyKey": "k-pub-1",
            "shown": wb_shown
        });
        let pub_err = recovery_ops::confirm(&f.state, &f.session, &run_id, &pub_req).await.unwrap_err();
        assert_eq!(pub_err.code, Some("WRITEBACK_FAILED"));
        assert!(pub_err.message.contains("当前正在建立或读取代码索引"), "{}", pub_err.message);
        let after_pub_blocked = f.run(&run_id).await.unwrap();
        assert_eq!(after_pub_blocked["phase"], "REVIEWED");
        assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");
        drop(idx_reading);
        test_hooks::clear_readers_wait(&id);

        // 制造冲突 -> 用真实入口 recovery_ops::confirm(action="overwrite") 遇另一会话的 Planning 读方被挡：
        fs::write(f.user.join("说明.txt"), "用户冲突改\r\n").unwrap();
        let rev1 = after_pub_blocked["revision"].as_i64().unwrap();
        let r1_for_shown = after_pub_blocked.clone();
        let wb_shown1 = f.state.db.call(move |conn| shown::write_back(conn, &r1_for_shown)).await.unwrap();
        let conflict_err = recovery_ops::confirm(
            &f.state,
            &f.session,
            &run_id,
            &json!({"action": "publish", "revision": rev1, "expectedSha": sha, "idempotencyKey": "k-pub-2", "shown": wb_shown1}),
        )
        .await
        .unwrap_err();
        assert_eq!(conflict_err.code, Some("WRITEBACK_CONFLICT"));

        let conflict_run = f.run(&run_id).await.unwrap();
        let rev2 = conflict_run["revision"].as_i64().unwrap();
        let r2_for_shown = conflict_run.clone();
        let wb_shown2 = f.state.db.call(move |conn| shown::write_back(conn, &r2_for_shown)).await.unwrap();
        let view = crate::local::conflict_view::conflict_content(&f.state, &f.session, &run_id, "说明.txt").await.unwrap();
        let seen = view["seen"].as_str().unwrap().to_string();
        let ov_req = json!({
            "action": "overwrite",
            "revision": rev2,
            "expectedSha": sha,
            "idempotencyKey": "k-ov-1",
            "shown": wb_shown2,
            "decisions": [{"path": "说明.txt", "choice": "useMember", "seen": seen}]
        });

        test_hooks::set_readers_wait(&id, Duration::from_millis(120));
        let (_folder, plan_reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let ov_err = recovery_ops::confirm(&f.state, &f.session, &run_id, &ov_req).await.unwrap_err();
        assert_eq!(ov_err.code, Some("RECOVERY_CONFLICT"));
        assert!(ov_err.message.contains("当前正在规划"), "{}", ov_err.message);
        // 表态、revision、idempotencyKey 全未消耗！
        let still_conflict = f.run(&run_id).await.unwrap();
        assert_eq!(still_conflict["revision"].as_i64().unwrap(), rev2);
        assert_eq!(still_conflict["writeBack"]["state"], "conflict");

        // 释放读方，用完全相同的 ov_req（含原 decisions 与原 idempotencyKey）提交直接成功！
        drop(plan_reading);
        test_hooks::clear_readers_wait(&id);
        let ov_ok = recovery_ops::confirm(&f.state, &f.session, &run_id, &ov_req).await.unwrap();
        assert_eq!(ov_ok["ok"], json!(true));
        assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员交付版\r\n");

        // 真实入口 recovery_ops::undo_write_back 遇 Compact 读方被挡 -> 释放后成功。
        let pub_run = f.run(&run_id).await.unwrap();
        let wb_id = pub_run["writeBack"]["id"].as_str().unwrap().to_string();
        let rev3 = pub_run["revision"].as_i64().unwrap();
        let undo_req = json!({"revision": rev3, "writeBackId": wb_id});

        test_hooks::set_readers_wait(&id, Duration::from_millis(120));
        let (_folder, compact_reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Compact).await.unwrap();
        let undo_err = recovery_ops::undo_write_back(&f.state, &f.session, &run_id, &undo_req).await.unwrap_err();
        assert!(undo_err.contains("当前正在整理对话摘要"), "{undo_err}");
        assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员交付版\r\n");

        drop(compact_reading);
        test_hooks::clear_readers_wait(&id);
        let undo_ok = recovery_ops::undo_write_back(&f.state, &f.session, &run_id, &undo_req).await.unwrap();
        assert_eq!(undo_ok["ok"], json!(true));
        assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "用户冲突改\r\n");

        let _ = integration.close(false).await;
        f.end().await;
    }
}

/// Q6: 读方接力（重叠持有共享锁）会导致写方在 wait_no_readers 中饿死超时。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q6_back_to_back_readers_starve_writer() {
    let f = Fixture::new("acc-q6-starve").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    test_hooks::set_readers_wait(&id, Duration::from_millis(150));

    let (_folder, r1) = reading_folder_as(&f.state, &user_str, ReaderKind::CodeIndex).await.unwrap();
    let waiting_rx = test_hooks::on_wait(&id);
    let st_bg = f.state.clone();
    let folder_bg = user_str.clone();
    let writer = tokio::spawn(async move { hold(&st_bg, &folder_bg).await });

    // 写方已拿 `<project>.lock` 并进入 wait_no_readers 等待 r1。
    waiting_rx.await.unwrap();
    // 此时新读方 r2 依然能畅通无阻地拿到共享读锁（没有写方优先排队机制）！
    let (_folder2, r2) = reading_folder_as(&f.state, &user_str, ReaderKind::Compact).await.unwrap();
    drop(r1);
    // r1 释放了，但 r2 接力占着 -> 写方被饿死直到超时。
    let err = writer.await.unwrap().err().expect("writer starved by overlapping r2");
    assert!(err.contains("当前正在整理对话摘要"), "{err}");
    drop(r2);
    test_hooks::clear_readers_wait(&id);
    f.end().await;
}

const ACC_MCP_CODE_ENV: &str = "AF_TEST_ACC_LKR1R_MCP_CODE";

#[tokio::test(flavor = "multi_thread")]
async fn acc_q8_mcp_code_tools_subprocess() {
    let Some(spec) = std::env::var_os(ACC_MCP_CODE_ENV) else { return };
    let spec = spec.to_string_lossy();
    let parts: Vec<&str> = spec.split('|').collect();
    assert_eq!(parts.len(), 2, "invalid {ACC_MCP_CODE_ENV}: {spec}");
    let (data_dir, session_id) = (PathBuf::from(parts[0]), parts[1]);

    let state = open_shared_on_data_dir(&data_dir);
    let res = crate::mcp::tools::call(&state, "get_repo_map", json!({"session_id": session_id})).await;
    state.orchestrator.shut_down();
    state.db.close();
    match res {
        Ok(val) => println!("MCP_CODE:OK:{}", val),
        Err(err) => println!("MCP_CODE:ERR:{}", err.message),
    }
}

/// Q8: 新增三种交错测试：三方交错、写方拿锁 1 失败锁 2 释放瞬间来读方、子进程 MCP 代码工具遇父进程 .cli.lock。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q8_three_way_interleaving_and_mcp_code_tools_under_cli_lock() {
    let mut w = world("acc-q8-interleave").await;
    let user = util::test_dir("acc-q8-interleave-user");
    put_file(&user, "src/lib.ts", b"export function hello() { return 1; }\n");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let data = w.data.to_path_buf();

    // 8A: 三方交错（规划读 R + 主控命令行读 C + 写方尝试 R+C），在 Barrier 处交汇，无死锁。
    {
        let b_hold = Arc::new(tokio::sync::Barrier::new(3));
        let b_release = Arc::new(tokio::sync::Barrier::new(3));

        let (d1, id1, bh1, br1) = (data.clone(), id.clone(), b_hold.clone(), b_release.clone());
        let t_plan = tokio::spawn(async move {
            let r = begin_reading_in(None, &d1, &id1, ReaderKind::Planning).await.unwrap();
            bh1.wait().await;
            br1.wait().await;
            drop(r);
        });

        let (m2, bh2, br2) = (mirror.clone(), b_hold.clone(), b_release.clone());
        let t_cli = tokio::spawn(async move {
            let c = killed_locks::hold_direct_cli(&m2).await.unwrap();
            bh2.wait().await;
            br2.wait().await;
            drop(c);
        });

        b_hold.wait().await;
        assert!(try_no_readers_now(&data, &id).unwrap().is_err());
        b_release.wait().await;
        t_plan.await.unwrap();
        t_cli.await.unwrap();
        assert!(try_no_readers_now(&data, &id).unwrap().is_ok());
    }

    // 8B: 写方拿到第一把 (no_readers)、拿第二把 (try_no_cli) 失败后释放第一把的瞬间，并发读方拿 R 成功且无死锁。
    {
        let cli = killed_locks::hold_direct_cli(&mirror).await.unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (d_r, id_r, b_r) = (data.clone(), id.clone(), barrier.clone());
        let reader_task = tokio::spawn(async move {
            b_r.wait().await;
            let r = begin_reading_in(None, &d_r, &id_r, ReaderKind::CodeIndex).await.unwrap();
            drop(r);
        });
        barrier.wait().await;
        let w_err = try_no_readers_now(&data, &id).unwrap().unwrap_err();
        assert!(matches!(w_err, ReadersBusy::DirectCli | ReadersBusy::Local(_) | ReadersBusy::OtherProcess), "{w_err:?}");
        reader_task.await.unwrap();
        drop(cli);
    }

    // 8C: 父进程持 .cli.lock，真实第二进程调 MCP get_repo_map -> 成功不自挡。
    {
        let ws = user.to_string_lossy().into_owned();
        let session = w
            .state
            .db
            .call(move |conn| {
                let s = repo::create_session(
                    conn,
                    repo::NewSession {
                        title: Some("MCP代码工具测试".into()),
                        workspace_path: Some(ws.clone()),
                        supervisor_agent_id: Some("claude".into()),
                        require_plan_approval: Some(false),
                    },
                    &ws,
                    "claude",
                )?;
                let sid = s["id"].as_str().unwrap();
                let all = crate::orchestrator::plugins::catalog(conn, sid, &[])?.unwrap();
                let item = all["items"].as_array().unwrap().iter().find(|i| i["id"] == json!("mcp:get_repo_map")).unwrap();
                let grant = json!({"id": "mcp:get_repo_map", "enabled": true, "revision": item["revision"], "confirmed": true});
                crate::orchestrator::plugins::change(conn, sid, &grant, &[])?;
                Ok(s)
            })
            .await
            .unwrap();
        let sid = session["id"].as_str().unwrap().to_string();
        let _cli = killed_locks::hold_direct_cli(&mirror).await.unwrap();

        let env_val = format!("{}|{sid}", w.data.display());
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "local::work::read_guard_paths_tests::acc_lkr1r_tests::acc_q8_mcp_code_tools_subprocess", "--nocapture"])
            .env(ACC_MCP_CODE_ENV, &env_val)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout.lines().find(|l| l.starts_with("MCP_CODE:")).unwrap_or_else(|| {
            panic!("missing MCP_CODE:\nstdout:{stdout}\nstderr:{}", String::from_utf8_lossy(&out.stderr));
        });
        assert!(line.starts_with("MCP_CODE:OK:"), "child MCP get_repo_map must succeed while parent holds .cli.lock: {line}");
    }
}

/// Q9 (丙): 无读方时四条正路（批准->派工->自动写回、@成员、撤销、刷新）行为与事件逐项正常，无多余“没有先刷新”。
#[tokio::test(flavor = "multi_thread")]
async fn acc_q9_no_reader_parity_all_four_flows() {
    // 1) @成员 + 同步 + 无多余提示
    let f = Fixture::new("acc-q9-parity").await;
    let mut events = f.state.hub.tap_for_test();
    fs::write(f.user.join("说明.txt"), "无读方用户改\r\n").unwrap();
    call_mention(&f, "run_q9_mention").await.unwrap();
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "无读方用户改\r\n");
    while let Ok(ev) = events.try_recv() {
        if ev["type"] == "MESSAGE_ADDED" {
            let content = ev["message"]["content"].as_str().unwrap_or_default();
            assert!(!content.contains("没有先刷新"), "unexpected skip-sync message: {content}");
        }
    }
    cleanup_live_runs(&f).await;
    let mut mrun = f.run("run_q9_mention").await.unwrap();
    mrun["phase"] = json!("ENDED");
    mrun["cancelled"] = json!(true);
    f.state.db.call(move |conn| runs::save_run(conn, "run_q9_mention", &mrun)).await.unwrap();

    // 2) 批准 -> 派工 -> 写回 -> 撤销
    let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_q9", "成员无读方版\r\n").await;
    let sha = run["candidateSha"].as_str().unwrap().to_string();
    let rev = run["revision"].as_i64().unwrap();
    let r_for_shown = run.clone();
    let wb_shown = f.state.db.call(move |conn| shown::write_back(conn, &r_for_shown)).await.unwrap();
    let pub_ok = recovery_ops::confirm(
        &f.state,
        &f.session,
        &run_id,
        &json!({"action": "publish", "revision": rev, "expectedSha": sha, "idempotencyKey": "k-q9-pub", "shown": wb_shown}),
    )
    .await
    .unwrap();
    assert_eq!(pub_ok["ok"], json!(true));
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员无读方版\r\n");

    let pub_run = f.run(&run_id).await.unwrap();
    let wb_id = pub_run["writeBack"]["id"].as_str().unwrap().to_string();
    let rev2 = pub_run["revision"].as_i64().unwrap();
    let undo_ok =
        recovery_ops::undo_write_back(&f.state, &f.session, &run_id, &json!({"revision": rev2, "writeBackId": wb_id})).await.unwrap();
    assert_eq!(undo_ok["ok"], json!(true));
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "无读方用户改\r\n");

    let _ = integration.close(false).await;
    f.end().await;

    // 3) 刷新（POST /api/local-projects/{id}/refresh）
    let mut w = world("acc-q9-refresh").await;
    let user = util::test_dir("acc-q9-refresh-user");
    put_file(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    put_file(&user, "a.txt", b"v2");
    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 202, "{body}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(w.data.join("local").join(&id).join("mirror").join("a.txt")).unwrap(), "v2");
}
