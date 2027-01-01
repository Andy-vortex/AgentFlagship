use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::local::mirror::{Area, MirrorError};
use crate::local::registry;
use crate::local::routes::tests::world;
use crate::local::scan::{Native, ScanOptions, Thresholds};
use crate::local::tidy::{self, Tidied};
use crate::util;

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

async fn load_project(state: &Shared, id: &str) -> LocalProject {
    let id = id.to_string();
    state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await.unwrap().unwrap()
}

fn direct_sync_options<'a>(data_dir: &Path, user_rules: &'a [String]) -> ScanOptions<'a> {
    ScanOptions {
        thresholds: Thresholds::V1,
        single_file_bytes: 50 * 1024 * 1024,
        disabled_rules: &[],
        user_rules,
        path_prefix_units: data_dir.to_string_lossy().encode_utf16().count() + 86,
        stop_after_files: super::super::scan::WALK_STOP_FILES,
    }
}

/// 1. 复现测试（先红后绿）：规划进行中（替身主控命令行停在 stdin 确定停靠点，零睡眠）触发刷新 -> 409 拒绝，副本内容不变，结束后刷新成功。
#[tokio::test(flavor = "multi_thread")]
async fn repro_planning_refresh_swaps_files_under_reader() {
    let mut w = world("lkr1-repro").await;
    let user = util::test_dir("lkr1-repro-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();

    let planned = planning(&w.state, &user.to_string_lossy()).await.unwrap();
    let mirror = PathBuf::from(&planned.folder);

    let script = r#"
const fs = require('fs');
const readline = require('readline');
const first = fs.readFileSync('a.txt', 'utf8');
process.stdout.write('FIRST:' + first + '\n');
const rl = readline.createInterface({ input: process.stdin });
rl.once('line', () => {
  const second = fs.readFileSync('a.txt', 'utf8');
  process.stdout.write('SECOND:' + second + '\n');
  rl.close();
  process.exit(0);
});
"#;
    let mut cmd = Command::new("node");
    cmd.args(["-e", script]).current_dir(&mirror).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().unwrap();
    let mut child_stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    reader.read_line(&mut first_line).unwrap();
    assert_eq!(first_line.trim(), "FIRST:v1");

    put(&user, "a.txt", b"v2");
    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;

    writeln!(child_stdin, "go").unwrap();
    drop(child_stdin);
    let mut second_line = String::new();
    reader.read_line(&mut second_line).unwrap();
    let _ = child.wait();

    assert_eq!(status, 409, "refresh during planning must be refused with 409, got {status} {body}");
    assert_eq!(body["code"], json!("LOCAL_PROJECT_IN_USE"));
    assert_eq!(body["error"], json!("当前正在规划，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));
    assert_eq!(second_line.trim(), "SECOND:v1", "mirror content must not change while planning reads it");

    // 规划结束后，稍后再试真的能成功把 v2 同步进副本。
    drop(planned.reading);
    assert!(!has_local_readers(&w.data, &id), "reader must unregister on drop");
    let (status2, body2) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status2, 202, "refresh must succeed after planning finishes: {body2}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v2");
}

/// 2. 读方 × 写方矩阵：规划 / 压缩摘要 / 代码索引 / 写回冲突查看 × 刷新 / 删除 / 整理 / 规划前同步 / hold / mirror::sync。
#[tokio::test(flavor = "multi_thread")]
async fn reader_writer_matrix_all_kinds_block_all_writers() {
    let mut w = world("lkr1-matrix").await;
    let user = util::test_dir("lkr1-matrix-user");
    put(&user, "a.txt", b"v1");
    let project_json = w.import(&user, Value::Null).await;
    let id = project_json["id"].as_str().unwrap().to_string();
    let row = load_project(&w.state, &id).await;
    let mirror = row.mirror_path.clone();
    let user_str = user.to_string_lossy().into_owned();

    test_hooks::set_readers_wait(&id, Duration::from_millis(120));

    let cases: [(&str, ReaderKind, &str); 4] = [
        ("planning", ReaderKind::Planning, "当前正在规划"),
        ("compact", ReaderKind::Compact, "当前正在整理对话摘要"),
        ("code_index", ReaderKind::CodeIndex, "当前正在建立或读取代码索引"),
        ("conflict_view", ReaderKind::ConflictView, "当前正在查看写回冲突"),
    ];

    for (name, kind, expected_who) in cases {
        let reading = match kind {
            ReaderKind::Planning => planning(&w.state, &user_str).await.unwrap().reading,
            ReaderKind::Compact => reading_folder_as(&w.state, &user_str, ReaderKind::Compact).await.unwrap().1,
            ReaderKind::CodeIndex => reading_mirror(&mirror, ReaderKind::CodeIndex).await.unwrap(),
            ReaderKind::ConflictView => {
                let run = json!({ "workspaceKey": user_str, "workspace": mirror.to_string_lossy() });
                reading_project(&w.state, &run).await.unwrap().1
            }
            ReaderKind::Other => unreachable!(),
        };

        // 写方 A：用户主动刷新 -> 409 立即拒绝，文案属实
        put(&user, "a.txt", format!("v-{name}").as_bytes());
        let (refresh_status, refresh_body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
        assert_eq!(refresh_status, 409, "{name}: refresh must be 409, got {refresh_body}");
        assert_eq!(refresh_body["code"], json!("LOCAL_PROJECT_IN_USE"));
        assert_eq!(refresh_body["error"], json!(format!("{expected_who}，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过")));

        // 写方 B：用户主动删除项目 -> 409 立即拒绝，文案属实
        let (del_status, del_body) = w.send("DELETE", &format!("/api/local-projects/{id}"), Value::Null).await;
        assert_eq!(del_status, 409, "{name}: delete must be 409, got {del_body}");
        assert_eq!(del_body["code"], json!("LOCAL_PROJECT_IN_USE"));
        assert_eq!(del_body["error"], json!(format!("{expected_who}，现在不能移除。请等它结束后再试，你的文件夹没有动过")));

        // 写方 C：后台整理（tidy -> claim_unasked）-> 跳过本轮
        assert_eq!(tidy::tidy(&w.state, &row, 0).await.unwrap(), Tidied::InUse, "{name}: tidy must see InUse");

        // 写方 D：规划前自动同步 -> 不换文件，返回当前副本 + 属实 note
        let p2 = planning(&w.state, &user_str).await.unwrap();
        let note = p2.note.as_deref().unwrap_or_default();
        assert!(note.contains(expected_who), "{name}: planning note must name active reader: {note}");
        assert!(note.contains("为免影响正在读取的内容，没有先刷新"), "{name}: {note}");
        assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v1", "{name}: concurrent planning must not swap files");
        drop(p2.reading);

        // 写方 E：work::hold（派工前同步 / 写回 / 撤销）-> 超时明白失败
        let hold_err = hold(&w.state, &user_str).await.err().expect("hold must time out while reader is active");
        assert_eq!(hold_err, format!("{expected_who}，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。"));

        // 写方 F：mirror::sync 底层写方入口兜底 -> MirrorError::Blocked
        let base = files::base(&w.data, &id).unwrap();
        let area = Area::new(&base, &user).unwrap();
        let rules = Vec::new();
        let opts = direct_sync_options(&w.data, &rules);
        let err = mirror::sync(&area, &opts, &Native, None, &AtomicBool::new(false), &mut |_, _, _| {})
            .await
            .expect_err("mirror::sync must block while reader is active");
        match err {
            MirrorError::Blocked(why) => assert!(why.contains(expected_who), "{name}: {why}"),
            other => panic!("{name}: expected MirrorError::Blocked, got {other:?}"),
        }

        // 副本内容始终未被换掉
        assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v1", "{name}: mirror stayed untouched");
        drop(reading);
    }

    test_hooks::clear_readers_wait(&id);

    // 所有读方注销后，刷新立刻恢复可用
    put(&user, "a.txt", b"v-after-all");
    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 202, "refresh must work once readers are gone: {body}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v-after-all");
}

/// 3. 两个读方并发：规划 + 代码索引同时读不互斥，文案同时属实列出两者；释放其一后只列剩余者；全释放后刷新成功。
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_readers_share_lock_and_report_truthfully() {
    let mut w = world("lkr1-concurrent-readers").await;
    let user = util::test_dir("lkr1-concurrent-readers-user");
    put(&user, "src/app.ts", b"export const v = 1;\n");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let user_str = user.to_string_lossy().into_owned();

    let p = planning(&w.state, &user_str).await.unwrap();
    let (idx_root, idx_reading) = crate::code_index::readable_root(&w.state, &user_str).await.unwrap();
    assert_eq!(PathBuf::from(&idx_root), PathBuf::from(&p.folder));

    // 两个读方并发时，刷新文案属实列出两者
    let (s1, b1) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(s1, 409);
    assert_eq!(b1["error"], json!("当前正在规划、正在建立或读取代码索引，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));

    // 释放规划，仅剩代码索引
    drop(p.reading);
    let (s2, b2) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(s2, 409);
    assert_eq!(b2["error"], json!("当前正在建立或读取代码索引，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));

    // 全部释放后，刷新成功
    drop(idx_reading);
    let (s3, b3) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(s3, 202, "{b3}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
}

/// 4. 真实 direct::run_cli 停靠点测试（仅持 `<project>.cli.lock`，不拿 `work::Reading`）：
/// 写方（刷新 / 删除 / 整理 / hold / mirror::sync）全部被挡住，放行后立即恢复。
#[tokio::test(flavor = "multi_thread")]
async fn direct_cli_alone_blocks_writers_and_releases_on_exit() {
    let mut w = world("lkr1-direct-cli").await;
    let user = util::test_dir("lkr1-direct-cli-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let row = load_project(&w.state, &id).await;
    let mirror = row.mirror_path.clone();
    let base = w.data.join("local").join(&id);
    let user_str = user.to_string_lossy().into_owned();

    let ready_flag = base.join("lkr1-cli-ready.flag");
    let stop_flag = base.join("lkr1-cli-stop.flag");
    let script = format!(
        "const fs=require('fs'); fs.writeFileSync({:?}, '1'); const t=setInterval(()=>{{ if(fs.existsSync({:?})){{ clearInterval(t); console.log('done'); process.exit(0); }} }}, 20);",
        ready_flag.to_string_lossy(),
        stop_flag.to_string_lossy()
    );
    let state_bg = w.state.clone();
    let mirror_str = mirror.to_string_lossy().into_owned();
    let cli_task = tokio::spawn(async move {
        let mut live = crate::orchestrator::direct::Live::quiet(&state_bg, "sess-lkr1-direct");
        let usage = crate::orchestrator::direct::CliUsage {
            cwd: &mirror_str,
            limit: Duration::from_secs(30),
            est_prompt: 0,
            model: None,
            prompt_chars: 1,
            by_stdin: None,
            instead: "",
            meter_prompt: None,
        };
        crate::orchestrator::direct::run_cli(&state_bg, "other", "node", vec!["-e".into(), script], &mut live, &usage).await
    });

    // 等替身 CLI 真正进入运行态（确定信号文件）
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready_flag.is_file() {
        assert!(Instant::now() < deadline, "direct::run_cli did not reach ready flag");
        tokio::task::yield_now().await;
    }

    test_hooks::set_readers_wait(&id, Duration::from_millis(120));

    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], json!("主控命令行正在读取程序里保存的那一份，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));

    let (del_status, del_body) = w.send("DELETE", &format!("/api/local-projects/{id}"), Value::Null).await;
    assert_eq!(del_status, 409, "{del_body}");
    assert_eq!(del_body["error"], json!("主控命令行正在读取程序里保存的那一份，现在不能移除。请等它结束后再试，你的文件夹没有动过"));

    assert_eq!(tidy::tidy(&w.state, &row, 0).await.unwrap(), Tidied::InUse);

    let hold_err = hold(&w.state, &user_str).await.err().expect("hold must block while direct::run_cli runs");
    assert!(hold_err.contains("主控命令行正在读取程序里保存的那一份"), "{hold_err}");

    let area = Area::new(&base, &user).unwrap();
    let rules = Vec::new();
    let opts = direct_sync_options(&w.data, &rules);
    let sync_err = mirror::sync(&area, &opts, &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap_err();
    assert!(matches!(sync_err, MirrorError::Blocked(_)), "{sync_err:?}");

    test_hooks::clear_readers_wait(&id);

    fs::write(&stop_flag, b"go").unwrap();
    assert!(cli_task.await.unwrap().is_some());

    put(&user, "a.txt", b"v2-after-cli");
    let (status2, body2) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status2, 202, "{body2}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v2-after-cli");
}

/// 5. 反方向：写方正在换文件（持 claim / hold）时，读方不许开始并属实拒绝；写方释放后读方立刻可用。
#[tokio::test(flavor = "multi_thread")]
async fn writer_in_progress_blocks_readers_from_starting() {
    let mut w = world("lkr1-reverse").await;
    let user = util::test_dir("lkr1-reverse-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let row = load_project(&w.state, &id).await;
    let mirror = row.mirror_path.clone();
    let user_str = user.to_string_lossy().into_owned();

    // 场景 A：刷新进行中（jobs::begin + claim）
    let job_turn = jobs::begin(&id, "COPYING").unwrap();
    let (job_turn, _) = job_turn.claim(&w.state, &row, None).await.unwrap();

    let err_compact = reading_folder_as(&w.state, &user_str, ReaderKind::Compact).await.unwrap_err();
    assert_eq!(err_compact, "这个本地文件夹项目正在导入或刷新，现在不能读取，请等刷新结束后再试。");

    let err_idx = reading_mirror(&mirror, ReaderKind::CodeIndex).await.unwrap_err();
    assert_eq!(err_idx, "这个本地文件夹项目正在导入或刷新，现在不能读取，请等刷新结束后再试。");

    drop(job_turn);

    // 场景 B：移除进行中（DELETING）
    let del_turn = jobs::begin(&id, "DELETING").unwrap();
    let (del_turn, _) = del_turn.claim(&w.state, &row, None).await.unwrap();
    let err_del = reading_folder_as(&w.state, &user_str, ReaderKind::Planning).await.unwrap_err();
    assert_eq!(err_del, "这个本地文件夹项目正在被移除，没有读取。");
    drop(del_turn);

    // 场景 C：自动写方持有 Hold（派工前同步 / 写回 / 撤销）
    let held = hold(&w.state, &user_str).await.unwrap().unwrap();
    let err_hold = reading_mirror(&mirror, ReaderKind::CodeIndex).await.unwrap_err();
    assert_eq!(err_hold, "程序正在更新这个本地文件夹项目里保存的那一份，现在不能读取，请稍后再试。");
    drop(held);

    // 写方释放后，读方立即成功
    let (_folder, reading) = reading_folder_as(&w.state, &user_str, ReaderKind::Compact).await.unwrap();
    drop(reading);
}

/// 6. work::hold 等待读方在上限内结束后顺利拿到锁继续（确定停靠点：hold 确实进入 wait_no_readers 后再放读锁）。
#[tokio::test(flavor = "multi_thread")]
async fn hold_waits_for_short_reader_and_succeeds() {
    let mut w = world("lkr1-hold-wait").await;
    let user = util::test_dir("lkr1-hold-wait-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let user_str = user.to_string_lossy().into_owned();

    let (_folder, reading) = reading_folder_as(&w.state, &user_str, ReaderKind::CodeIndex).await.unwrap();
    let waiting = test_hooks::on_wait(&id);
    let state_bg = w.state.clone();
    let folder_bg = user_str.clone();
    let waiter = tokio::spawn(async move { hold(&state_bg, &folder_bg).await });
    // 确定停靠点：hold 已真正进入 wait_no_readers 并在等待读锁释放，此时再放读锁。
    waiting.await.unwrap();
    drop(reading);
    let held = waiter.await.unwrap().expect("hold must succeed once reader finishes").expect("local project hold");
    drop(held);
}

const EXT_READER_ENV: &str = "AF_TEST_LKR1_EXTERNAL_READER";
const EXT_CLI_ENV: &str = "AF_TEST_LKR1_EXTERNAL_CLI";

/// 子进程辅助入口：在真实第二进程中持有 `<project>.reading.lock` 共享锁，打印 `READER_READY` 后阻塞直至被杀。
#[test]
fn lkr1_external_reader_subprocess() {
    let Some(spec) = std::env::var_os(EXT_READER_ENV) else { return };
    let spec = spec.to_string_lossy();
    let Some((data, id)) = spec.split_once('|') else {
        panic!("invalid {EXT_READER_ENV}");
    };
    let _reading = lock::reading(Path::new(data), id).expect("reading lock io").expect("reading lock acquired");
    println!("\nREADER_READY");
    loop {
        std::thread::park();
    }
}

/// 子进程辅助入口：在真实第二进程中持有 `<project>.cli.lock` 共享锁，打印 `CLI_READY` 后阻塞直至被杀。
#[test]
fn lkr1_external_cli_subprocess() {
    let Some(spec) = std::env::var_os(EXT_CLI_ENV) else { return };
    let spec = spec.to_string_lossy();
    let Some((data, id)) = spec.split_once('|') else {
        panic!("invalid {EXT_CLI_ENV}");
    };
    let _cli = lock::cli_shared(Path::new(data), id).expect("cli lock io");
    println!("\nCLI_READY");
    loop {
        std::thread::park();
    }
}

fn spawn_helper(test_fn: &str, env_key: &str, env_val: &str, ready_marker: &str) -> std::process::Child {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test_fn, "--nocapture"]).env(env_key, env_val).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().unwrap();
    let ready = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|l| l == ready_marker);
    assert!(ready, "helper {test_fn} did not print {ready_marker}");
    child
}

/// 7. 跨进程读锁 + 崩溃恢复：真实第二进程持 `reading.lock` 时，刷新/删除/mirror::sync/hold 全被拒绝；
/// 杀掉第二进程（模拟崩溃）后，OS 自动释放锁，刷新立刻恢复可用。
#[tokio::test(flavor = "multi_thread")]
async fn cross_process_reader_blocks_writers_and_crash_recovers_refresh() {
    let mut w = world("lkr1-xproc-reader").await;
    let user = util::test_dir("lkr1-xproc-reader-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let user_str = user.to_string_lossy().into_owned();

    let env_val = format!("{}|{id}", w.data.display());
    let mut child =
        spawn_helper("local::work::read_guard_tests::lkr1_external_reader_subprocess", EXT_READER_ENV, &env_val, "READER_READY");

    test_hooks::set_readers_wait(&id, Duration::from_millis(120));
    put(&user, "a.txt", b"v2-xproc");

    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], json!("LOCAL_PROJECT_IN_USE"));
    assert_eq!(body["error"], json!("另一个进程正在读取程序里保存的那一份，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));

    let (del_status, del_body) = w.send("DELETE", &format!("/api/local-projects/{id}"), Value::Null).await;
    assert_eq!(del_status, 409, "{del_body}");
    assert_eq!(del_body["error"], json!("另一个进程正在读取程序里保存的那一份，现在不能移除。请等它结束后再试，你的文件夹没有动过"));

    let hold_err = hold(&w.state, &user_str).await.err().expect("hold must refuse while external reader lives");
    assert_eq!(hold_err, "另一个进程正在读取程序里保存的那一份，等待超时仍未结束，这次没有继续。你的文件夹没有改动，请等它结束后再试。");

    let area = Area::new(&base, &user).unwrap();
    let rules = Vec::new();
    let opts = direct_sync_options(&w.data, &rules);
    let sync_err = mirror::sync(&area, &opts, &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap_err();
    assert!(matches!(sync_err, MirrorError::Blocked(_)), "{sync_err:?}");

    test_hooks::clear_readers_wait(&id);

    // 模拟读方进程崩溃（直接 kill），OS 自动释放锁，刷新立刻可用。
    let _ = child.kill();
    let _ = child.wait();

    let (status2, body2) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status2, 202, "refresh must recover after reader crash: {body2}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v2-xproc");
}

/// 8. 跨进程主控 CLI 锁 + 崩溃恢复：真实第二进程持 `cli.lock` 时，刷新/mirror::sync 被拒绝，崩溃后恢复。
#[tokio::test(flavor = "multi_thread")]
async fn cross_process_cli_blocks_refresh_and_crash_recovers() {
    let mut w = world("lkr1-xproc-cli").await;
    let user = util::test_dir("lkr1-xproc-cli-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");

    let env_val = format!("{}|{id}", w.data.display());
    let mut child = spawn_helper("local::work::read_guard_tests::lkr1_external_cli_subprocess", EXT_CLI_ENV, &env_val, "CLI_READY");

    put(&user, "a.txt", b"v2-xproc-cli");
    let (status, body) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], json!("主控命令行正在读取程序里保存的那一份，现在不能刷新或导入。请等它结束后再试，你的文件夹没有动过"));

    let area = Area::new(&base, &user).unwrap();
    let rules = Vec::new();
    let opts = direct_sync_options(&w.data, &rules);
    let sync_err = mirror::sync(&area, &opts, &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap_err();
    assert!(matches!(sync_err, MirrorError::Blocked(_)), "{sync_err:?}");

    let _ = child.kill();
    let _ = child.wait();

    let (status2, body2) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status2, 202, "refresh must recover after CLI crash: {body2}");
    let _ = w.until(&id, |p| p["progress"].is_null()).await;
    assert_eq!(fs::read_to_string(mirror.join("a.txt")).unwrap(), "v2-xproc-cli");
}
