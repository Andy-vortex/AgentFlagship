use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::*;
use crate::local::conflict_view::{OverwriteChoice, OverwriteDecision};
use crate::local::killed_locks;
use crate::local::mirror::{Area, MirrorError};
use crate::local::publish::{self, Landing};
use crate::local::routes::tests::world;
use crate::local::undo;
use crate::orchestrator::dispatch::{DispatchOptions, dispatch};
use crate::orchestrator::git_run::RunIntegration;
use crate::orchestrator::local_run_tests::{Fixture, git, task};
use crate::orchestrator::{recovery, recovery_ops, runs};
use crate::org::effective::Way;
use crate::server::{AppState, Hub};
use crate::{repo, util};

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn cli_agent(id: &str, name: &str, exe: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "displayName": name,
        "kind": "cli",
        "installed": true,
        "executablePath": exe,
        "roleTag": "dev"
    })
}

fn open_shared_on_data_dir(data: &Path) -> Shared {
    let hub = Arc::new(Hub::default());
    Arc::new(AppState {
        access: crate::access::Access::new(0, false),
        db: crate::db::Db::start(crate::db::open_database(data).unwrap().conn),
        secrets: Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
        pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
        hub,
        installs: crate::install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: RwLock::new(vec![cli_agent("claude", "Claude", "node"), cli_agent("codex", "Codex", "node")]),
        first_installed_cli: "claude".into(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::load(data),
        skills: crate::skills::Library::open(data),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    })
}

fn project_id_of(mirror: &Path) -> String {
    mirror.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned()
}

/// 构造一轮已批准、成员交付了 `说明.txt = member_content` 并通过验收（`phase = REVIEWED`）的运行记录与候选工作树。
async fn prepare_reviewed_run(f: &Fixture, plan: &str, member_content: &str) -> (String, Value, Arc<RunIntegration>) {
    f.card(plan, json!({})).await;
    f.approve(plan).await.unwrap();
    let run_id = format!("run_{plan}");
    let run = f.run(&run_id).await.unwrap();
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    fs::write(candidate.join("说明.txt"), member_content).unwrap();
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "member delivery"]).await;
    let sha = git(&candidate, &["rev-parse", "HEAD"]).await;

    // 移除活跃运行标记并通过 RunIntegration::reconnect 打开指向新交付提交 sha 的候选集成句柄。
    let prev = {
        let (run_ref, _) = f.state.orchestrator.registry().run(&run_id).expect("live run");
        let guard = run_ref.lock().await;
        guard.integration.clone().expect("integration")
    };
    f.state.orchestrator.registry().remove(&run_id);
    let base = crate::orchestrator::git_run::Base {
        workspace: prev.workspace.to_string_lossy().into_owned(),
        repository: prev.repository.clone(),
        original_branch: prev.original_branch.clone(),
        original_sha: prev.original_head.clone(),
    };
    let integration =
        Arc::new(RunIntegration::reconnect(&base, &candidate, &prev.candidate_branch, &sha).await.expect("reconnect integration"));

    let folder = f.user.to_string_lossy().into_owned();
    let mut reviewed = run.clone();
    reviewed["phase"] = json!("REVIEWED");
    reviewed["settled"] = json!(true);
    reviewed["candidateSha"] = json!(sha);
    reviewed["publishIntent"] = json!(sha);
    reviewed["policy"]["approvedVerificationChecksByWorkspace"] = json!({ &folder: ["test"] });
    let orig = run["originalSha"].as_str().unwrap().to_string();
    reviewed["attempts"] = json!([{
        "taskId": "t1",
        "threadId": run["taskThreads"]["t1"],
        "agentId": "codex",
        "exitedAt": 5,
        "exitCode": 0,
        "receipt": "PASSED",
        "input": orig,
        "before": orig,
        "after": sha
    }]);
    reviewed["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["ok"]});
    reviewed["qualityRequired"] = json!(false);
    let rid = run_id.clone();
    let tid = run["taskThreads"]["t1"].as_str().unwrap().to_string();
    let policy_val = reviewed["policy"].clone();
    let saved = reviewed.clone();
    let stored = f
        .state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 1)",
                rusqlite::params![crate::orchestrator::routing::POLICY_KEY, policy_val.to_string()],
            )?;
            let _ = runs::update_thread(conn, &tid, &json!({"status": "DONE", "progress": 100, "receipt": {"status": "PASSED"}}))?;
            runs::save_run(conn, &rid, &saved)
        })
        .await
        .unwrap();
    assert!(crate::orchestrator::delivery::has_review(&stored), "has_review must be true: {stored}");
    (run_id, stored, integration)
}

const MCP_DISPATCH_ENV: &str = "AF_TEST_LKR1R_MCP_DISPATCH";

/// 子进程辅助入口（模拟 `--mcp-stdio` 进程）：在同一 `data_dir` 上调 `mcp::tools::dispatch_worker`，
/// 把结果 JSON 打印到 stdout。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1r_mcp_dispatch_subprocess() {
    let Some(spec) = std::env::var_os(MCP_DISPATCH_ENV) else { return };
    let spec = spec.to_string_lossy();
    let parts: Vec<&str> = spec.split('|').collect();
    assert_eq!(parts.len(), 3, "invalid {MCP_DISPATCH_ENV}: {spec}");
    let (data_dir, session_id, project_id) = (PathBuf::from(parts[0]), parts[1], parts[2]);

    test_hooks::set_readers_wait(project_id, Duration::from_millis(150));

    let state = open_shared_on_data_dir(&data_dir);
    let args = json!({
        "agent_id": "codex",
        "task_title": "MCP 跨进程派工测试",
        "execution_spec": "验证主控命令行持 .cli.lock 时 MCP dispatch_worker 可正常派工",
        "target_files": ["a.txt"]
    });
    let res = crate::mcp::tools::dispatch_worker(&state, &args, session_id).await;
    state.orchestrator.shut_down();
    state.db.close();
    match res {
        Ok(val) => println!("MCP_RESULT:OK:{}", val),
        Err(err) => println!("MCP_RESULT:ERR:{}", err.message),
    }
}

/// 1. 第一条（先红后绿）：直接响应的主控命令行（以内部副本为工作目录、持 `.cli.lock`）经跨进程 MCP 调 `dispatch_worker`。
#[tokio::test(flavor = "multi_thread")]
async fn repro_direct_cli_mcp_dispatch_succeeds_without_sync() {
    let mut w = world("lkr1r-mcp-self").await;
    let user = util::test_dir("lkr1r-mcp-self-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let user_str = user.to_string_lossy().into_owned();

    let ws = user_str.clone();
    let session = w
        .state
        .db
        .call(move |conn| {
            repo::create_session(
                conn,
                repo::NewSession {
                    title: Some("MCP 派工测试".into()),
                    workspace_path: Some(ws.clone()),
                    supervisor_agent_id: Some("claude".into()),
                    require_plan_approval: Some(false),
                },
                &ws,
                "claude",
            )
        })
        .await
        .unwrap();
    let session_id = session["id"].as_str().unwrap().to_string();

    let _cli_guard = killed_locks::hold_direct_cli(&mirror).await.expect("must hold direct cli guard on mirror");
    put(&user, "a.txt", b"v2");

    let env_val = format!("{}|{session_id}|{id}", w.data.display());
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "local::work::read_guard_paths_tests::lkr1r_mcp_dispatch_subprocess", "--nocapture"])
        .env(MCP_DISPATCH_ENV, &env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let result_line = stdout.lines().find(|l| l.starts_with("MCP_RESULT:")).unwrap_or_else(|| {
        panic!("subprocess did not emit MCP_RESULT:\nstdout:\n{stdout}\nstderr:\n{}", String::from_utf8_lossy(&output.stderr));
    });

    assert!(
        result_line.starts_with("MCP_RESULT:OK:"),
        "MCP dispatch_worker must succeed while direct CLI holds .cli.lock, got: {result_line}"
    );
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v1", "mirror must stay at v1 while direct CLI reads it");

    let sid2 = session_id.clone();
    let msgs = w.state.db.call(move |conn| repo::list_messages(conn, &sid2)).await.unwrap();
    let notice = msgs
        .iter()
        .find(|m| m["type"] == "SYSTEM_EVENT" && m["content"].as_str().is_some_and(|c| c.contains("为免影响正在读取的内容，没有先刷新")))
        .unwrap_or_else(|| panic!("expected truthful SYSTEM_EVENT in session, messages: {msgs:?}"));
    let text = notice["content"].as_str().unwrap();
    assert!(text.contains("主控命令行正在读取程序里保存的那一份"), "notice must truthfully name direct CLI: {text}");
}

/// 2. 第一条 + 第二条第 3 行：直接点名派工（`@成员`）在有读方时不同步照常派 + 如实发 `SYSTEM_EVENT`；无读方时照常同步且不发跳过刷新提示。
#[tokio::test(flavor = "multi_thread")]
async fn direct_mention_dispatch_succeeds_without_sync_when_reader_active() {
    let f = Fixture::new("lkr1r-mention").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let head_v1 = f.head().await;

    // 2a. 有规划读方在读时，用户改了文件夹，直接点名派工不换副本文件、照常派工并发属实 SYSTEM_EVENT。
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
    fs::write(f.user.join("说明.txt"), "用户新改\r\n").unwrap();

    let mut locked = Map::new();
    locked.insert("t1".into(), json!("codex"));
    let opts = DispatchOptions {
        run_id: "run_mention_with_reader".into(),
        locked,
        allow_auto_publish: false,
        way: Some(Way::Mention),
        ..Default::default()
    };
    dispatch(&f.state, &f.session, &[task()], "直接点名", opts).await.expect("mention dispatch must succeed while reader active");

    assert_eq!(f.head().await, head_v1, "mirror must not sync while reader is active");
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "第一版\r\n");
    let run = f.run("run_mention_with_reader").await.expect("run recorded");
    assert_eq!(run["phase"], "RUNNING");

    let sid = f.session.clone();
    let msgs = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let notice = msgs
        .iter()
        .find(|m| m["type"] == "SYSTEM_EVENT" && m["content"].as_str().is_some_and(|c| c.contains("为免影响正在读取的内容，没有先刷新")))
        .expect("truthful SYSTEM_EVENT");
    let text = notice["content"].as_str().unwrap();
    assert!(text.contains("当前正在规划"), "notice must name planning reader: {text}");
    assert!(text.contains("这次派工用的是"), "notice wording: {text}");

    // 清理第一轮并释放读方。
    let (run_ref, _) = f.state.orchestrator.registry().run("run_mention_with_reader").unwrap();
    if let Some(i) = run_ref.lock().await.integration.clone() {
        i.close(false).await.unwrap();
    }
    f.state.orchestrator.registry().remove("run_mention_with_reader");
    let mut ended = run.clone();
    ended["cancelled"] = json!(true);
    ended["phase"] = json!("ENDED");
    f.state.db.call(move |conn| runs::save_run(conn, "run_mention_with_reader", &ended)).await.unwrap();
    drop(reading);

    // 2b. 无读方时直接点名派工照常同步，不新增跳过刷新提示。
    let before_events = msgs.len();
    let mut locked2 = Map::new();
    locked2.insert("t1".into(), json!("codex"));
    let opts2 = DispatchOptions {
        run_id: "run_mention_no_reader".into(),
        locked: locked2,
        allow_auto_publish: false,
        way: Some(Way::Mention),
        ..Default::default()
    };
    dispatch(&f.state, &f.session, &[task()], "无读方点名", opts2).await.expect("mention dispatch without reader");
    assert_ne!(f.head().await, head_v1, "mirror must sync when no reader is active");
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "用户新改\r\n");

    let sid2 = f.session.clone();
    let msgs2 = f.state.db.call(move |conn| repo::list_messages(conn, &sid2)).await.unwrap();
    assert_eq!(msgs2.len(), before_events, "no skip-sync SYSTEM_EVENT when no reader is active");
    f.end().await;
}

/// 3. 第二条第 1 行：用户批准方案（`approve.rs` → `hold`）被读方挡下后卡片仍在 `PENDING`、无 run 无派工；
/// 读方结束后再批一次成功，无重复派工。
#[tokio::test(flavor = "multi_thread")]
async fn approve_card_blocked_by_reader_keeps_card_and_succeeds_after() {
    let f = Fixture::new("lkr1r-approve").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    test_hooks::set_readers_wait(&id, Duration::from_millis(120));

    f.card("plan_blocked", json!({})).await;
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::CodeIndex).await.unwrap();

    let err = f.approve("plan_blocked").await.expect_err("approve must be blocked by active reader");
    assert_eq!(err, "当前正在建立或读取代码索引，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。");
    assert_eq!(f.plan("plan_blocked").await["status"], "PENDING", "card must remain PENDING");
    assert!(f.run("run_plan_blocked").await.is_none(), "no run must be created when blocked");
    assert!(f.state.orchestrator.registry().run("run_plan_blocked").is_none(), "no live dispatch");

    drop(reading);
    test_hooks::clear_readers_wait(&id);

    f.approve("plan_blocked").await.expect("approve must succeed after reader finishes");
    assert_eq!(f.plan("plan_blocked").await["status"], "APPROVED");
    let run = f.run("run_plan_blocked").await.expect("run created once");
    assert_eq!(run["phase"], "RUNNING");
    assert_eq!(run["threadIds"].as_array().unwrap().len(), 1, "no duplicate threads");
    f.end().await;
}

/// 4. 第二条第 2 行：免批准自动开始（`plans.rs::propose` → `work::approve_now`）
/// 4a) 规划自己持着的读锁在 `propose` 之前已释放（验证 `chat.rs` 源码守卫 + 实际调用）；
/// 4b) 若有别的读方挡着，`propose` 把方案留在待批准卡片上不丢成果，读方结束后点批准成功。
#[tokio::test(flavor = "multi_thread")]
async fn auto_approve_propose_with_and_without_other_reader() {
    // 4a) 源码核实：`chat.rs` 在 `propose(state, proposal)` 之前已释放 `_kept`（规划读锁）。
    let chat_src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/orchestrator/chat.rs")).unwrap();
    let drop_pos = chat_src.find("drop(_kept);").expect("chat.rs must drop(_kept) before propose");
    let propose_pos = chat_src.find("propose(state, proposal).await").expect("chat.rs must call propose");
    assert!(drop_pos < propose_pos, "chat.rs must release planning read lock before propose");

    let f = Fixture::new("lkr1r-propose").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [&sid])?)).await.unwrap();

    // 4b) 有别的读方（代码索引）占用时，propose 降级保留待批准卡片，成果不丢；读方结束后点批准成功。
    test_hooks::set_readers_wait(&id, Duration::from_millis(120));
    let mut events = f.state.hub.tap_for_test();
    let (_folder, other_reader) = reading_folder_as(&f.state, &user_str, ReaderKind::CodeIndex).await.unwrap();

    crate::orchestrator::plans::propose_for_test(&f.state, &f.session, "m_user", vec![task()]).await.expect("propose falls back to card");

    // 验证广播了属实 ERROR 事件且卡片保留为 PENDING。
    let mut saw_error = None;
    while let Ok(ev) = events.try_recv() {
        if ev["type"] == "ERROR" {
            saw_error = ev["message"].as_str().map(str::to_string);
        }
    }
    assert_eq!(
        saw_error.as_deref(),
        Some("当前正在建立或读取代码索引，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。")
    );
    let sid2 = f.session.clone();
    let msgs = f.state.db.call(move |conn| repo::list_messages(conn, &sid2)).await.unwrap();
    let card = msgs.iter().rev().find(|m| m["type"] == "PLAN_APPROVAL_CARD").expect("plan card kept");
    let plan_id = card["planPayload"]["planId"].as_str().unwrap().to_string();
    assert_eq!(card["planPayload"]["status"], "PENDING");

    // 释放读方后，在保留的方案卡上点批准成功！
    drop(other_reader);
    test_hooks::clear_readers_wait(&id);
    f.approve(&plan_id).await.expect("approving kept card must succeed after reader ends");
    assert_eq!(f.run(&format!("run_{plan_id}")).await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

/// 5. 第二条第 4 行 & 第 5 行：自动写回（`publish::land`）、用户点写回、逐份表态覆盖（`conflict_view::prepare_overwrite`）。
#[tokio::test(flavor = "multi_thread")]
async fn auto_writeback_manual_publish_and_overwrite_blocked_by_reader() {
    let f = Fixture::new("lkr1r-writeback").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_wb", "成员改的新内容\r\n").await;
    let user_before = fs::read_to_string(f.user.join("说明.txt")).unwrap();

    // 5a. 自动写回被读方挡下 -> Landing::Waiting(state="failed")，用户文件夹未动，恢复区给出 publish + end 按钮。
    test_hooks::set_readers_wait(&id, Duration::from_millis(120));
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();

    let landing = publish::land(&f.state, &integration, &run, None, async { None }, || false).await;
    let record = match landing {
        Landing::Waiting(rec) => rec,
        Landing::Done(_) | Landing::NotAllowed(_) => panic!("writeback must not proceed while reader is active"),
    };
    assert_eq!(record["state"], "failed");
    assert_eq!(
        record["message"],
        json!("没有写回，你的文件夹保持原样。当前正在规划，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。")
    );
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), user_before, "user folder untouched");

    // 落库如 batch_review.rs 所示（phase=REVIEWED, writeBack=record），核对恢复区按钮。
    let mut blocked_run = run.clone();
    blocked_run["writeBack"] = record.clone();
    let rid = run_id.clone();
    let saved_blocked = f.state.db.call(move |conn| runs::save_run(conn, &rid, &blocked_run)).await.unwrap();
    let checked = recovery::inspect(&f.state, &saved_blocked, &[], false).await.unwrap();
    let actions: Vec<&str> = checked.preview["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(actions.contains(&"publish") && actions.contains(&"end"), "recovery actions: {actions:?}, preview: {}", checked.preview);

    // 5b. 读方结束后，用户在恢复区点“写回文件夹”成功，成果一样不丢。
    drop(reading);
    test_hooks::clear_readers_wait(&id);
    let done = publish::land(&f.state, &integration, &saved_blocked, None, async { None }, || false).await;
    assert!(matches!(done, Landing::Done(_)), "publish must succeed after reader ends");
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员改的新内容\r\n");

    integration.close(false).await.unwrap();
    f.end().await;

    // 5c. 逐份表态覆盖（conflict_view::prepare_overwrite）被读方挡下 -> 409 RECOVERY_CONFLICT，表态与冲突状态不丢，读方结束后成功。
    let f2 = Fixture::new("lkr1r-overwrite").await;
    let id2 = project_id_of(&f2.mirror);
    let user_str2 = f2.user.to_string_lossy().into_owned();
    let (run_id2, run2, integration2) = prepare_reviewed_run(&f2, "plan_ov", "成员冲突版\r\n").await;
    // 用户改动同一文件制造冲突。
    fs::write(f2.user.join("说明.txt"), "用户自己改的\r\n").unwrap();
    let conflict_rec = match publish::land(&f2.state, &integration2, &run2, None, async { None }, || false).await {
        Landing::Waiting(rec) => rec,
        Landing::Done(_) | Landing::NotAllowed(_) => panic!("expected conflict"),
    };
    assert_eq!(conflict_rec["state"], "conflict");
    let mut conflict_run = run2.clone();
    conflict_run["writeBack"] = conflict_rec.clone();
    let rid2 = run_id2.clone();
    let saved_conflict = f2.state.db.call(move |conn| runs::save_run(conn, &rid2, &conflict_run)).await.unwrap();
    let rev_before = saved_conflict["revision"].as_i64().unwrap();

    // 查冲突视图拿 seen 摘要（用户已看完并做出逐份表态）。
    let view = crate::local::conflict_view::conflict_content(&f2.state, &f2.session, &run_id2, "说明.txt").await.unwrap();
    let seen = view["seen"].as_str().unwrap().to_string();
    let decisions = vec![OverwriteDecision { path: "说明.txt".into(), choice: OverwriteChoice::UseMember { seen } }];

    test_hooks::set_readers_wait(&id2, Duration::from_millis(120));
    let (_folder, reading2) = reading_folder_as(&f2.state, &user_str2, ReaderKind::Planning).await.unwrap();
    let err = crate::local::conflict_view::prepare_overwrite(&f2.state, &f2.session, &run_id2, &user_str2, &decisions)
        .await
        .err()
        .expect("prepare_overwrite must fail while reader active");
    assert_eq!(err.code, Some("RECOVERY_CONFLICT"));
    assert_eq!(err.message, "当前正在规划，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。");
    // 冲突状态、revision 和用户文件夹原封不动。
    let after_blocked = f2.run(&run_id2).await.unwrap();
    assert_eq!(after_blocked["writeBack"]["state"], "conflict");
    assert_eq!(after_blocked["revision"].as_i64().unwrap(), rev_before);
    assert_eq!(fs::read_to_string(f2.user.join("说明.txt")).unwrap(), "用户自己改的\r\n");

    // 读方结束后，用同一份表态再次提交直接成功！
    drop(reading2);
    test_hooks::clear_readers_wait(&id2);
    let prep = crate::local::conflict_view::prepare_overwrite(&f2.state, &f2.session, &run_id2, &user_str2, &decisions)
        .await
        .expect("prepare_overwrite must succeed with same decisions after reader ends");
    let landed = publish::land(&f2.state, &integration2, &after_blocked, Some(prep), async { None }, || false).await;
    assert!(matches!(landed, Landing::Done(_)), "overwrite must succeed");
    assert_eq!(fs::read_to_string(f2.user.join("说明.txt")).unwrap(), "成员冲突版\r\n");

    integration2.close(false).await.unwrap();
    f2.end().await;
}

/// 6. 第二条第 6 行：撤销写回（`undo.rs`）被读方挡下后仍可撤销、文件夹无半撤销状态，读方结束后撤销成功。
#[tokio::test(flavor = "multi_thread")]
async fn undo_blocked_by_reader_leaves_folder_untouched_and_succeeds_after() {
    let f = Fixture::new("lkr1r-undo").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_undo", "写回后的内容\r\n").await;

    let written_rec = match publish::land(&f.state, &integration, &run, None, async { None }, || false).await {
        Landing::Done(rec) => rec,
        Landing::Waiting(rec) => panic!("expected writeback to succeed: {rec}"),
        Landing::NotAllowed(why) => panic!("nobody was asked: {why:?}"),
    };
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "写回后的内容\r\n");
    let mut pub_run = run.clone();
    pub_run["phase"] = json!("PUBLISHED");
    pub_run["settled"] = json!(true);
    pub_run["writeBack"] = written_rec;
    let rid = run_id.clone();
    let saved_pub = f.state.db.call(move |conn| runs::save_run(conn, &rid, &pub_run)).await.unwrap();
    assert!(publish::can_undo(&saved_pub));

    test_hooks::set_readers_wait(&id, Duration::from_millis(120));
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();

    let err = undo::undo(&f.state, &saved_pub).await.expect_err("undo must fail while reader active");
    assert_eq!(err, "当前正在规划，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。");
    // 用户文件夹保持原样（无半撤销），记录仍可撤销。
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "写回后的内容\r\n");
    let still_run = f.run(&run_id).await.unwrap();
    assert!(still_run["writeBack"]["undo"].is_null());
    assert!(publish::can_undo(&still_run));

    drop(reading);
    test_hooks::clear_readers_wait(&id);
    let undone = undo::undo(&f.state, &still_run).await.expect("undo must succeed after reader ends");
    assert_eq!(undone["undo"]["state"], "undone");
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");

    integration.close(false).await.unwrap();
    f.end().await;
}

/// 7. 第二条第 7 行：启动时补收 / 收尾（`recovery_ops::reconcile`）遇到读方被挡后保留待补状态，
/// 读方结束后下次 `reconcile` 仍会补收完成。
#[tokio::test(flavor = "multi_thread")]
async fn reconcile_blocked_by_reader_retries_next_time() {
    let f = Fixture::new("lkr1r-reconcile").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_rec", "待补收内容\r\n").await;

    let written_rec = match publish::land(&f.state, &integration, &run, None, async { None }, || false).await {
        Landing::Done(rec) => rec,
        Landing::Waiting(rec) => panic!("expected writeback: {rec}"),
        Landing::NotAllowed(why) => panic!("nobody was asked: {why:?}"),
    };
    let mut pub_run = run.clone();
    pub_run["phase"] = json!("PUBLISHED");
    pub_run["settled"] = json!(true);
    pub_run["writeBack"] = written_rec;
    let rid = run_id.clone();
    let saved_pub = f.state.db.call(move |conn| runs::save_run(conn, &rid, &pub_run)).await.unwrap();
    // 模拟写回已进用户文件夹但副本尚未推进且尚未 settle（重启补收场景）：
    // 把 mirror 退回到 originalSha，把 run 设为 REVIEWED + settled=false + writeBack.state="written"。
    let orig = saved_pub["originalSha"].as_str().unwrap().to_string();
    git(&f.mirror, &["reset", "--hard", &orig]).await;
    let mut half_settled = saved_pub.clone();
    half_settled["phase"] = json!("REVIEWED");
    half_settled["settled"] = json!(false);
    let rid2 = run_id.clone();
    f.state.db.call(move |conn| runs::save_run(conn, &rid2, &half_settled)).await.unwrap();

    test_hooks::set_readers_wait(&id, Duration::from_millis(120));
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();

    // 第一次 reconcile 被读方挡下：保留 settled = false，副本未推进，下次仍会补收。
    recovery_ops::reconcile(&f.state).await;
    let after_blocked = f.run(&run_id).await.unwrap();
    assert_eq!(after_blocked["settled"], json!(false), "settled must stay false when blocked by reader");
    assert_eq!(f.head().await, orig, "mirror must stay at originalSha while reader is active");

    // 读方结束后，再次 reconcile 补收成功：副本推进到 candidateSha 且 settled = true。
    drop(reading);
    test_hooks::clear_readers_wait(&id);
    recovery_ops::reconcile(&f.state).await;
    let after_done = f.run(&run_id).await.unwrap();
    assert_eq!(after_done["settled"], json!(true), "reconcile must settle once reader finishes");
    assert_eq!(after_done["phase"], json!("PUBLISHED"));
    assert_eq!(f.head().await, after_done["candidateSha"].as_str().unwrap());

    let _ = integration.close(false).await;
    f.end().await;
}

/// 8. 第二条常见组合：对话压缩摘要（`ReaderKind::Compact`）短暂持锁撞上批准 / 写回 -> 等完继续，不失败（零睡眠，确定信号）。
#[tokio::test(flavor = "multi_thread")]
async fn compact_reader_finishes_within_wait_so_approve_and_writeback_succeed() {
    let f = Fixture::new("lkr1r-compact-combo").await;
    let user_str = f.user.to_string_lossy().into_owned();
    f.card("plan_compact", json!({})).await;

    let id = project_id_of(&f.mirror);
    let (_folder, compact_reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Compact).await.unwrap();
    let waiting_rx = test_hooks::on_wait(&id);
    let state_bg = f.state.clone();
    let session_bg = f.session.clone();
    let approve_task = tokio::spawn(async move {
        crate::orchestrator::approve::as_shown(&state_bg, &session_bg, &json!({"planId": "plan_compact", "revisionCount": 0})).await
    });
    // 确定停靠点：等批准真正进入 wait_no_readers 撞上压缩摘要读锁后，再释放压缩摘要读锁。
    waiting_rx.await.unwrap();
    drop(compact_reading);
    approve_task.await.unwrap().expect("approve must wait for compact reader and succeed");
    assert_eq!(f.plan("plan_compact").await["status"], "APPROVED");
    f.end().await;
}

/// 9. 第三条第 2 点：两把锁（`reading.lock` 与 `cli.lock`）四种先后顺序用确定停靠点走一遍，验证无死锁。
#[tokio::test(flavor = "multi_thread")]
async fn lock_ordering_all_four_interleavings_no_deadlock() {
    let f = Fixture::new("lkr1r-lock-order").await;
    let id = project_id_of(&f.mirror);
    let data = f.data.to_path_buf();
    let mirror = f.mirror.clone();

    // 顺序 A：读方先拿 R 再拿 C，然后写方尝试拿 R+C -> 写方非阻塞返回 Err，无死锁。
    {
        let r = begin_reading_in(None, &data, &id, ReaderKind::Planning).await.unwrap();
        let c = killed_locks::hold_direct_cli(&mirror).await.unwrap();
        assert!(try_no_readers_now(&data, &id).unwrap().is_err());
        drop(c);
        drop(r);
    }

    // 顺序 B：写方先拿 R 再拿 C，然后读方在 R 上被挡（非阻塞探针），写方释放后读方拿 R+C 成功。
    {
        let w = try_no_readers_now(&data, &id).unwrap().unwrap();
        assert!(lock::reading(&data, &id).unwrap().is_none(), "reader blocked on R while writer holds R+C");
        drop(w);
        let r = begin_reading_in(None, &data, &id, ReaderKind::Planning).await.unwrap();
        let c = killed_locks::hold_direct_cli(&mirror).await.unwrap();
        drop(c);
        drop(r);
    }

    // 顺序 C：读方先拿 R（未拿 C），确定停靠点处写方来拿 R -> 写方非阻塞失败不持任何锁，读方顺利拿 C。
    {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let d1 = data.clone();
        let id1 = id.clone();
        let m1 = mirror.clone();
        let reader_task = tokio::spawn(async move {
            let r = begin_reading_in(None, &d1, &id1, ReaderKind::Planning).await.unwrap();
            b1.wait().await;
            let c = killed_locks::hold_direct_cli(&m1).await.unwrap();
            drop(c);
            drop(r);
        });
        barrier.wait().await;
        assert!(try_no_readers_now(&data, &id).unwrap().is_err());
        reader_task.await.unwrap();
    }

    // 顺序 D：仅持 C 的直接调用先拿 C，同时写方拿 R 后非阻塞尝试拿 C -> 写方立刻放 R 并返回 Err(DirectCli)，无死锁。
    {
        let c = killed_locks::hold_direct_cli(&mirror).await.unwrap();
        let res = try_no_readers_now(&data, &id).unwrap();
        assert_eq!(res.unwrap_err(), ReadersBusy::DirectCli);
        // 写方已释放 R，此时别的读方可以立刻拿到 R（证明写方未残留 R）。
        let r = lock::reading(&data, &id).unwrap();
        assert!(r.is_some(), "writer must release R immediately when C is busy");
        drop(r);
        drop(c);
    }

    f.end().await;
}

/// 10. 第三条第 3 点：实测写方持 `work::Turn`（带 `NoReadersGuard` 独占 `.cli.lock`）时，`killed_locks` 探针的行为。
/// 写方独占 `.cli.lock` 时，再问一次系统（`try_no_cli`）撞上的是写方自己，返回 `None`。清锁线因此先看本进程自己是不是
/// 正独占着它（`keeps_clis_out`），是就不再问；那一半由 `lkr1m_tests.rs` 钉住。
#[tokio::test(flavor = "multi_thread")]
async fn killed_locks_probe_is_conservative_while_writer_holds_no_readers_guard() {
    let f = Fixture::new("lkr1r-killed-probe").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let hold = hold(&f.state, &user_str).await.unwrap().expect("local hold");
    // 写方已通过 NoReadersGuard 独占持有 .cli.lock，谁再用 try_no_cli 问都是 None。
    assert!(holds_no_readers(&f.data, &id));
    assert!(lock::try_no_cli(&f.data, &id).unwrap().is_none(), "try_no_cli sees writer's own exclusive .cli.lock");
    drop(hold);
    assert!(!holds_no_readers(&f.data, &id));
    assert!(lock::try_no_cli(&f.data, &id).unwrap().is_some(), "try_no_cli succeeds once writer releases");
    f.end().await;
}

/// 11. 第四条：`local/mirror/out.rs`（`take_back` / `mark_back`）底层兜底：有读方或 `.cli.lock` 时拒绝修改副本，释放后成功。
#[tokio::test(flavor = "multi_thread")]
async fn mirror_out_commit_back_blocked_by_reader_and_cli() {
    let f = Fixture::new("lkr1r-out-guard").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let base = f.mirror.parent().unwrap().to_path_buf();
    let area = Area::new(&base, &f.user).unwrap();
    let head_before = f.head().await;

    // 读方持 Reading 时，mark_back 被 Blocked 拒绝。
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::CodeIndex).await.unwrap();
    let err = mirror::out::mark_back(&area).await.unwrap_err();
    assert!(matches!(err, MirrorError::Blocked(ref why) if why.contains("当前正在建立或读取代码索引")), "{err:?}");
    assert_eq!(f.head().await, head_before);
    drop(reading);

    // 主控命令行持 .cli.lock 时，take_back 被 Blocked 拒绝。
    let cli = killed_locks::hold_direct_cli(&f.mirror).await.unwrap();
    let err2 = mirror::out::take_back(&area, &[]).await.unwrap_err();
    assert!(matches!(err2, MirrorError::Blocked(ref why) if why.contains("主控命令行正在读取")), "{err2:?}");
    assert_eq!(f.head().await, head_before);
    drop(cli);

    // 全部释放后，mark_back 正常成功。
    mirror::out::mark_back(&area).await.expect("mark_back must succeed when idle");
    assert_ne!(f.head().await, head_before);
    f.end().await;
}

/// 12. 边界要求：无读方时，批准 → 派工 → 写回完整正路写的文件、记录、事件和先后顺序与基底逐项相同。
#[tokio::test(flavor = "multi_thread")]
async fn no_reader_full_path_approve_dispatch_writeback_unchanged() {
    let f = Fixture::new("lkr1r-no-reader-e2e").await;
    let mut events = f.state.hub.tap_for_test();
    fs::write(f.user.join("说明.txt"), "用户初版\r\n").unwrap();

    // 1) 批准 + 派工
    f.card("plan_e2e", json!({})).await;
    f.approve("plan_e2e").await.expect("approve without reader");
    let run_id = "run_plan_e2e";
    let run = f.run(run_id).await.unwrap();
    assert_eq!(run["targetKind"], "localFolder");
    assert_eq!(run["userApproved"], json!(true));
    assert_eq!(run["phase"], "RUNNING");
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "用户初版\r\n");

    // 验证事件顺序：MESSAGE_UPDATED（批准） -> THREAD_UPDATED -> SESSION_UPDATED（EXECUTING），无多余的跳过刷新 SYSTEM_EVENT。
    let mut kinds = Vec::new();
    while let Ok(ev) = events.try_recv() {
        let t = ev["type"].as_str().unwrap_or_default().to_string();
        if matches!(t.as_str(), "MESSAGE_UPDATED" | "THREAD_UPDATED" | "SESSION_UPDATED" | "MESSAGE_ADDED") {
            if t == "MESSAGE_ADDED" {
                let content = ev["message"]["content"].as_str().unwrap_or_default();
                assert!(!content.contains("没有先刷新"), "no skip-sync event when no reader: {content}");
            }
            kinds.push(t);
        }
    }
    let idx_msg = kinds.iter().position(|k| k == "MESSAGE_UPDATED").expect("MESSAGE_UPDATED");
    let idx_thr = kinds.iter().position(|k| k == "THREAD_UPDATED").expect("THREAD_UPDATED");
    let idx_ses = kinds.iter().position(|k| k == "SESSION_UPDATED").expect("SESSION_UPDATED");
    assert!(idx_msg < idx_thr && idx_thr < idx_ses, "event order: {kinds:?}");

    // 2) 模拟成员交付并通过验收 -> 写回用户文件夹与副本。
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    fs::write(candidate.join("说明.txt"), "成员最终交付\r\n").unwrap();
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "deliver"]).await;
    let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
    let prev = {
        let (run_ref, _) = f.state.orchestrator.registry().run(run_id).unwrap();
        let guard = run_ref.lock().await;
        guard.integration.clone().unwrap()
    };
    f.state.orchestrator.registry().remove(run_id);
    let base = crate::orchestrator::git_run::Base {
        workspace: prev.workspace.to_string_lossy().into_owned(),
        repository: prev.repository.clone(),
        original_branch: prev.original_branch.clone(),
        original_sha: prev.original_head.clone(),
    };
    let integration =
        Arc::new(RunIntegration::reconnect(&base, &candidate, &prev.candidate_branch, &sha).await.expect("reconnect e2e integration"));

    let mut reviewed = run.clone();
    reviewed["phase"] = json!("REVIEWED");
    reviewed["candidateSha"] = json!(sha);
    reviewed["review"] = json!({"sha": sha, "checks": [], "passed": true, "reasons": ["ok"]});
    let landing = publish::land(&f.state, &integration, &reviewed, None, async { None }, || false).await;
    let rec = match landing {
        Landing::Done(rec) => rec,
        Landing::Waiting(rec) => panic!("writeback must succeed without reader: {rec}"),
        Landing::NotAllowed(why) => panic!("nobody was asked: {why:?}"),
    };
    assert_eq!(rec["state"], "written");
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员最终交付\r\n");
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "成员最终交付\r\n");

    integration.close(false).await.unwrap();
    f.end().await;
}

#[path = "acc_lkr1r_tests.rs"]
mod acc_lkr1r_tests;

#[path = "lkr1s_tests.rs"]
mod lkr1s_tests;

#[path = "acclkr1s_tests.rs"]
mod acclkr1s_tests;
