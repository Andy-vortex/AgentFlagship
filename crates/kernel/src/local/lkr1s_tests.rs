use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{FixedOffset, LocalResult, TimeZone};
use serde_json::{Map, Value, json};

use super::test_hooks::DispatchAt;
use super::*;
use crate::local::publish::{self, Landing};
use crate::local::routes::tests::{limit, world};
use crate::orchestrator::dispatch::{DispatchOptions, dispatch};
use crate::orchestrator::local_run_tests::{Fixture, task};
use crate::orchestrator::stopping::{self, Asked};
use crate::orchestrator::wrap_up::{At, Pause};
use crate::orchestrator::{compact, recovery_ops, runs};
use crate::org::effective::Way;
use crate::{repo, util};

fn put_file(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

async fn call_mention(f: &Fixture, run_id: &str) -> Result<(), String> {
    let mut locked = Map::new();
    locked.insert("t1".into(), json!("codex"));
    let opts = DispatchOptions { run_id: run_id.into(), locked, allow_auto_publish: false, way: Some(Way::Mention), ..Default::default() };
    dispatch(&f.state, &f.session, &[task()], "lkr1s测试", opts).await
}

/// A mention that goes on by itself and stops at `at`: its end, that it is there, and what lets it go on.
type Stopped = (tokio::task::JoinHandle<Result<(), String>>, tokio::sync::oneshot::Sender<()>);
async fn mention_stopped_at(f: &Fixture, run_id: &'static str, at: DispatchAt) -> Stopped {
    let (arrived, resume) = test_hooks::pause_dispatch(run_id, at);
    let (st, sid) = (f.state.clone(), f.session.clone());
    let going = tokio::spawn(async move {
        let locked = Map::from_iter([("t1".to_string(), json!("codex"))]);
        let opts = DispatchOptions { run_id: run_id.into(), locked, way: Some(Way::Mention), ..Default::default() };
        dispatch(&st, &sid, &[task()], "lkr1s测试", opts).await
    });
    arrived.await.expect("the dispatch must come this far");
    (going, resume)
}

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let mut mklink = std::process::Command::new("cmd");
    mklink.args(["/c", "mklink", "/J"]).arg(link).arg(target).stdin(std::process::Stdio::null());
    let out = mklink.creation_flags(0x0800_0000).output().unwrap(); // CREATE_NO_WINDOW
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

async fn notice_messages(state: &Shared, sid: &str) -> Vec<String> {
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
}

/// 阻断一补充：读方在判断之后、派工落库之前才来 / 才走的两个确定性时序（不睡眠）。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b1_reader_arrives_or_leaves_between_check_and_persist() {
    // 时序 1：无读方完成同步后、落库之前，读方才来 -> Hold 仍占着 NoReadersGuard，非阻塞读锁被挡，派工完成后读方立即可得。
    {
        let f = Fixture::new("lkr1s-b1-arrive").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        let (arrived, resume) = test_hooks::pause_dispatch("run_b1_arrive", DispatchAt::Checked);
        let st = f.state.clone();
        let sid = f.session.clone();
        let bg = tokio::spawn(async move {
            let mut locked = Map::new();
            locked.insert("t1".into(), json!("codex"));
            let opts = DispatchOptions {
                run_id: "run_b1_arrive".into(),
                locked,
                allow_auto_publish: false,
                way: Some(Way::Mention),
                ..Default::default()
            };
            dispatch(&st, &sid, &[task()], "时序1", opts).await
        });
        arrived.await.unwrap();
        // 派工已完成同步但尚未落库：NoReadersGuard 仍在，新读方拿不到 OS 共享读锁。
        assert!(holds_no_readers(&f.data, &id), "NoReadersGuard must still be held before dispatch returns");
        assert!(lock::reading(&f.data, &id).unwrap().is_none(), "reader arriving before persist must be blocked while writer holds Hold");
        let _ = resume.send(());
        bg.await.unwrap().unwrap();
        assert!(f.run("run_b1_arrive").await.is_some());
        // 派工结束后读方立即可得。
        let (_folder, r) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        drop(r);
        f.end().await;
    }

    // 时序 2：有读方通过判断（跳过同步）后、派工落库之前，读方才走 -> 派工照旧用旧副本落库并写出恰好 1 条属实提示。
    {
        let f = Fixture::new("lkr1s-b1-leave").await;
        let user_str = f.user.to_string_lossy().into_owned();
        fs::write(f.user.join("说明.txt"), "用户新改但未刷新\r\n").unwrap();
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let (arrived, resume) = test_hooks::pause_dispatch("run_b1_leave", DispatchAt::Checked);
        let st = f.state.clone();
        let sid = f.session.clone();
        let bg = tokio::spawn(async move {
            let mut locked = Map::new();
            locked.insert("t1".into(), json!("codex"));
            let opts = DispatchOptions {
                run_id: "run_b1_leave".into(),
                locked,
                allow_auto_publish: false,
                way: Some(Way::Mention),
                ..Default::default()
            };
            dispatch(&st, &sid, &[task()], "时序2", opts).await
        });
        arrived.await.unwrap();
        // 判断之后、落库之前：读方离开。
        drop(reading);
        assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0, "notice must not be written before run starts");
        let _ = resume.send(());
        bg.await.unwrap().unwrap();
        assert!(f.run("run_b1_leave").await.is_some());
        // 确实用的是旧副本，且恰好 1 条提示。
        assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "第一版\r\n");
        let notices = notice_messages(&f.state, &f.session).await;
        assert_eq!(notices.len(), 1, "exactly 1 truthful notice after run starts: {notices:?}");
        f.end().await;
    }
}

/// 阻断一补充：有读方且上次撤销尚未补记进内部副本（COPY_BEHIND）时，不能改副本也不能跳过，必须如实拒绝派工。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b1_copy_behind_with_reader_refuses_dispatch_truthfully() {
    let f = Fixture::new("lkr1s-b1-copybehind").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let (run_id, mut run, integration) = prepare_reviewed_run(&f, "plan_cb", "成员版\r\n").await;
    run["phase"] = json!("PUBLISHED");
    run["settled"] = json!(true);
    run["writeBack"] = json!({
        "id": "wb-cb",
        "state": "written",
        "undo": { "id": "un-cb", "state": "undone", "copyBehind": true }
    });
    let rid = run_id.clone();
    f.state.db.call(move |conn| runs::save_run(conn, &rid, &run)).await.unwrap();

    let head_before = f.head().await;
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
    let err = call_mention(&f, "run_cb_blocked").await.unwrap_err();
    assert!(err.contains("上次撤销还没有记进程序里保存的那一份"), "{err}");
    assert!(err.contains("当前正在规划"), "{err}");
    assert!(err.contains("这次没有派工"), "{err}");
    assert_eq!(f.head().await, head_before, "internal copy must not be mutated while reader is active");
    assert!(f.run("run_cb_blocked").await.is_none());
    drop(reading);
    let _ = integration.close(false).await;
    f.end().await;
}

/// 阻断二补充：建工作树失败、建线程写库失败等失败点均 0 条提示；成功时 1 条且位于第一条成员输出之前；DST 重叠小时取较早时间。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b2_failure_points_zero_notices_and_dst_overlap_earliest() {
    // 1) DST 夏令时回拨重叠小时：LocalResult::Ambiguous(earlier, later) 必须取 earlier，不能退回“上次导入时”。
    {
        let edt = FixedOffset::west_opt(4 * 3600).unwrap();
        let est = FixedOffset::west_opt(5 * 3600).unwrap();
        let earlier = edt.with_ymd_and_hms(2026, 11, 1, 1, 30, 0).unwrap();
        let later = est.with_ymd_and_hms(2026, 11, 1, 1, 30, 0).unwrap();
        let formatted = format_mapped_sync_time(LocalResult::Ambiguous(earlier, later));
        assert_eq!(formatted, "2026-11-01 01:30", "overlapping DST hour must pick earliest, not fallback");
        assert_eq!(format_mapped_sync_time::<FixedOffset>(LocalResult::None), "上次导入时");
        assert_eq!(format_mapped_sync_time(LocalResult::Single(earlier)), "2026-11-01 01:30");
    }

    // 2) 建工作树失败（HEAD 指向不存在分支导致 RunIntegration::target 失败）：对话里 0 条提示。
    {
        let f = Fixture::new("lkr1s-b2-wtfail").await;
        let user_str = f.user.to_string_lossy().into_owned();
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let head_file = f.mirror.join(".git").join("HEAD");
        let saved_head = fs::read_to_string(&head_file).unwrap();
        let (going, resume) = mention_stopped_at(&f, "run_b2_wtfail", DispatchAt::Registered).await;
        fs::write(&head_file, "ref: refs/heads/nonexistent-branch-for-test\n").unwrap();
        resume.send(()).unwrap();
        going.await.unwrap().unwrap();
        let run = f.run("run_b2_wtfail").await.expect("it was registered before the candidate failed");
        assert!(run["candidatePath"].as_str().is_none_or(str::is_empty), "no candidate was made: {run}");
        assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0, "worktree failure must leave 0 skip-sync notices");
        fs::write(&head_file, saved_head).unwrap();
        drop(reading);
        f.end().await;
    }

    // 3) 建线程写库失败（对 threads 表挂 BEFORE INSERT 触发器制造写库失败）：对话里 0 条提示。
    {
        let f = Fixture::new("lkr1s-b2-dbfail").await;
        let user_str = f.user.to_string_lossy().into_owned();
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        f.state
            .db
            .call(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER fail_thread_insert BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'inject_thread_fail'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let err = call_mention(&f, "run_b2_dbfail").await.unwrap_err();
        assert!(err.contains("保存任务") || err.contains("inject_thread_fail"), "{err}");
        assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0, "thread DB failure must leave 0 skip-sync notices");
        f.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER fail_thread_insert;")?)).await.unwrap();
        drop(reading);
        f.end().await;
    }
}

/// 阻断一补充：同步在拷文件之前就会拒绝的情形（文件夹超过同意过的大小、太大、副本的 .git 里有指向别处的链接），
/// 有读方时同样拒绝，话逐字相同，也不动副本。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b1_what_a_sync_refuses_before_copying_is_refused_with_a_reader_too() {
    for (case, said) in [("ask", "超出了你同意过的大小"), ("large", "太大，不能派工"), ("link", "没有成功")] {
        let f = Fixture::new(&format!("lkr1s-b1-{case}")).await;
        let user_str = f.user.to_string_lossy().into_owned();
        let elsewhere = f.data.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let link = f.mirror.join(".git").join("leads-away");
        match case {
            "ask" => limit(&f.user, 1, 50),
            "large" => limit(&f.user, 0, 1),
            _ => link_dir(&link, &elsewhere),
        }
        let head = f.head().await;
        let without = call_mention(&f, "run_b1_without").await.unwrap_err();
        assert!(without.contains(said), "{case}: {without}");
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
        let with = call_mention(&f, "run_b1_with").await.unwrap_err();
        assert_eq!(with, without, "{case}");
        assert!(f.run("run_b1_with").await.is_none() && f.head().await == head, "{case}");
        assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0, "{case}");
        drop(reading);
        if case == "link" {
            assert!(link.symlink_metadata().is_ok(), "a look must not take the link out");
            fs::remove_dir(&link).or_else(|_| fs::remove_file(&link)).unwrap();
        }
        f.end().await;
    }
}

/// 阻断二补充：登记之后、候选建好之前被停止，没有成员开工，那句话不出现；登记之前读派工设置失败同样 0 条。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b2_stopped_while_preparing_or_settings_unreadable_leaves_no_notice() {
    let f = Fixture::new("lkr1s-b2-stopprep").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();

    let (going, resume) = mention_stopped_at(&f, "run_b2_unread", DispatchAt::Checked).await;
    f.state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE providers RENAME TO providers_away;")?)).await.unwrap();
    resume.send(()).unwrap();
    let why = going.await.unwrap().unwrap_err();
    assert!(why.contains("读取派工设置"), "{why}");
    f.state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE providers_away RENAME TO providers;")?)).await.unwrap();
    assert!(f.run("run_b2_unread").await.is_none());
    assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0);

    let (going, resume) = mention_stopped_at(&f, "run_b2_stopped", DispatchAt::Registered).await;
    let (_, ctl) = f.state.orchestrator.registry().run("run_b2_stopped").expect("registered");
    assert_eq!(ctl.stops.stop(), stopping::Phase::Stopped);
    resume.send(()).unwrap();
    going.await.unwrap().unwrap();
    assert_eq!(notice_messages(&f.state, &f.session).await.len(), 0, "nobody was given anything on the old copy");
    drop(reading);
    f.end().await;
}

/// 阻断二补充：那句话写下时还没有任何成员被叫到（`At::Begun` 在排班之前），重启后的收拾也不补写、不重写。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_b2_notice_comes_before_any_member_and_once_across_a_restart() {
    let f = Fixture::new("lkr1s-b2-order").await;
    let user_str = f.user.to_string_lossy().into_owned();
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
    let begun = Arc::new(Pause { at: At::Begun, reached: tokio::sync::Notify::new(), go: tokio::sync::Notify::new() });
    *f.state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(begun.clone());
    let (going, resume) = mention_stopped_at(&f, "run_b2_order", DispatchAt::Checked).await;
    resume.send(()).unwrap();
    begun.reached.notified().await;
    assert_eq!(f.run("run_b2_order").await.unwrap()["phase"], "RUNNING");
    assert_eq!(notice_messages(&f.state, &f.session).await.len(), 1, "told before anybody is scheduled");
    *f.state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = None;
    begun.go.notify_one();
    going.await.unwrap().unwrap();
    drop(reading);

    let (run, _) = f.state.orchestrator.registry().run("run_b2_order").unwrap();
    let candidate = run.lock().await.integration.clone().unwrap();
    f.state.orchestrator.registry().remove("run_b2_order");
    assert_eq!(f.state.db.call(runs::recover).await.unwrap(), 1);
    recovery_ops::reconcile(&f.state).await;
    assert_ne!(f.run("run_b2_order").await.unwrap()["phase"], "RUNNING", "the restart was noticed");
    assert_eq!(notice_messages(&f.state, &f.session).await.len(), 1);
    candidate.close(false).await.unwrap();
    f.end().await;
}

/// 非阻断 3 的另一面：写方占着独占锁干活时，正在尝试进来的读方已经登记在表里（还没拿到锁），不能把写方半路打断。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb3_a_reader_that_only_tries_does_not_stop_the_writer_at_work() {
    let f = Fixture::new("lkr1s-nb3-try").await;
    let id = project_id_of(&f.mirror);
    fs::write(f.user.join("说明.txt"), "用户新改\r\n").unwrap();
    let held = hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let trying = LocalReaderEntry::register(&f.data, &id, ReaderKind::CodeIndex);
    held.sync(&f.state).await.expect("the writer has everyone out already");
    drop(trying);
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "用户新改\r\n");
    drop(held);
    f.end().await;
}

/// 非阻断 2：写回等读方时被停止，说的是写回的话，不是“没有派工”；文件夹没动，之后照样能写回。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb2_a_write_back_stopped_while_it_waits_says_so_in_its_own_words() {
    let f = Fixture::new("lkr1s-nb2-land").await;
    let id = project_id_of(&f.mirror);
    let (_, run, integration) = prepare_reviewed_run(&f, "plan_stop", "成员版\r\n").await;
    let (_folder, reading) = reading_folder_as(&f.state, &f.user.to_string_lossy(), ReaderKind::Compact).await.unwrap();
    let waiting = test_hooks::on_wait(&id);
    let asked = Asked::now(&f.state, &f.session);
    let (st, with, of) = (f.state.clone(), integration.clone(), run.clone());
    let landing =
        tokio::spawn(async move { stopping::on_behalf(asked, publish::land(&st, &with, &of, None, async { None }, || false)).await });
    waiting.await.unwrap();
    f.state.orchestrator.registry().stops.stop(&f.session);
    let Landing::Waiting(record) = landing.await.unwrap() else { panic!("a stopped write-back must not go on") };
    let said = record["message"].as_str().unwrap();
    assert!(said.contains(STOPPED_WAITING) && !said.contains("派工"), "{said}");
    assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");
    drop(reading);
    assert!(matches!(publish::land(&f.state, &integration, &run, None, async { None }, || false).await, Landing::Done(_)));
    integration.close(false).await.unwrap();
    f.end().await;
}

/// 同上，另外两个写方：撤销和逐份覆盖。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb2_an_undo_and_an_overwrite_stopped_while_they_wait_say_so_too() {
    let f = Fixture::new("lkr1s-nb2-undo").await;
    let id = project_id_of(&f.mirror);
    let folder = f.user.to_string_lossy().into_owned();
    let run = json!({ "workspaceKey": folder, "workspace": f.mirror.to_string_lossy() });
    let (_folder, reading) = reading_folder_as(&f.state, &folder, ReaderKind::Compact).await.unwrap();
    for undoes in [true, false] {
        let waiting = test_hooks::on_wait(&id);
        let asked = Asked::now(&f.state, &f.session);
        let (st, sid, run, key) = (f.state.clone(), f.session.clone(), run.clone(), folder.clone());
        let work = async move {
            match undoes {
                true => crate::local::undo::hold_for(&st, &run).await.map(drop),
                false => {
                    let prepared = crate::local::conflict_view::prepare_overwrite(&st, &sid, "run_none", &key, &[]).await;
                    prepared.map(drop).map_err(|e| e.message)
                }
            }
        };
        let work = tokio::spawn(stopping::on_behalf(asked, work));
        waiting.await.unwrap();
        f.state.orchestrator.registry().stops.stop(&f.session);
        assert_eq!(work.await.unwrap().unwrap_err(), STOPPED_WAITING, "undo: {undoes}");
    }
    drop(reading);
    f.end().await;
}

/// 用户结束一轮时要等项目锁（`lock_for`）：之后点的停止不能让“结束”做不成。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb2_a_stop_does_not_keep_the_end_of_a_run_from_its_lock() {
    let f = Fixture::new("lkr1s-nb2-end").await;
    let id = project_id_of(&f.mirror);
    let elsewhere = lock::project(&f.data, &id).unwrap().unwrap();
    let asked = Asked::now(&f.state, &f.session);
    f.state.orchestrator.registry().stops.stop(&f.session);
    let waiting = test_hooks::on_lock_wait(&id);
    let (st, mirror) = (f.state.clone(), f.mirror.clone());
    let ending = tokio::spawn(stopping::on_behalf(asked, async move { lock_for(&st, &mirror).await.map(|found| found.is_some()) }));
    // Refused at once, it never waits: then `ending` is over first.
    tokio::pin!(ending);
    tokio::select! {
        early = &mut ending => panic!("it must wait for the lock: {early:?}"),
        reached = waiting => reached.unwrap(),
    }
    drop(elsewhere);
    assert_eq!(ending.await.unwrap(), Ok(true));
    f.end().await;
}

/// 直接派工在等项目锁时被停止赶上，和登记之前被赶上一样交代：没人等回答的在对话里说一次，有人等的只回答；会话不再算在干活。
#[tokio::test(flavor = "multi_thread")]
async fn a_dispatch_stopped_while_it_waits_for_the_folder_is_told_like_any_other() {
    for (caller, told) in [(stopping::Caller::Background, 1), (stopping::Caller::Sync, 0)] {
        let f = Fixture::new(&format!("stopjoin-{caller:?}")).await;
        let id = project_id_of(&f.mirror);
        let elsewhere = lock::project(&f.data, &id).unwrap().unwrap();
        let sid = f.session.clone();
        f.state.db.call(move |conn| crate::orchestrator::store::set_status(conn, &sid, "EXECUTING", None)).await.unwrap();
        let asked = Asked::now(&f.state, &f.session);
        let waiting = test_hooks::on_lock_wait(&id);
        let (st, sid) = (f.state.clone(), f.session.clone());
        let going = tokio::spawn(stopping::on_behalf(asked, async move {
            let locked = Map::from_iter([("t1".to_string(), json!("codex"))]);
            let opts = DispatchOptions { run_id: "run_waits".into(), locked, way: Some(Way::Mention), caller, ..Default::default() };
            dispatch(&st, &sid, &[task()], "等项目锁", opts).await
        }));
        waiting.await.unwrap();
        f.state.orchestrator.registry().stops.stop(&f.session);
        assert_eq!(going.await.unwrap().unwrap_err(), stopping::NOT_STARTED, "{caller:?}");
        drop(elsewhere);
        let sid = f.session.clone();
        let read = move |conn: &mut rusqlite::Connection| Ok((repo::list_messages(conn, &sid)?, repo::get_session(conn, &sid)?));
        let (messages, session) = f.state.db.call(read).await.unwrap();
        assert_eq!(messages.iter().filter(|m| m["content"] == stopping::NOT_STARTED).count(), told, "{caller:?}: {messages:?}");
        assert_eq!(session.unwrap()["planStatus"], "IDLE", "{caller:?}");
        assert!(f.run("run_waits").await.is_none() && f.state.orchestrator.registry().run("run_waits").is_none(), "{caller:?}");
        f.end().await;
    }
}

/// 非阻断 4：三个代码工具各自等读锁时，关程序马上打断，话属实。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb4_each_code_tool_waiting_to_read_ends_with_the_program() {
    use crate::code_index::{blueprint, query};
    for tool in ["body", "references", "blueprint"] {
        let f = Fixture::new(&format!("lkr1s-nb4-{tool}")).await;
        let id = project_id_of(&f.mirror);
        let writer = hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
        let waiting = test_hooks::on_reading_wait(&id);
        let (st, root) = (f.state.clone(), f.mirror.to_string_lossy().into_owned());
        let asking = tokio::spawn(async move {
            match tool {
                "body" => {
                    let opts =
                        query::BodyOptions {
                            file: "说明.txt".into(), symbol: None, start_line: None, end_line: None, context_lines: None
                        };
                    query::symbol_body(&st, &root, opts).await
                }
                "references" => query::references(&st, &root, "answer", 30.0).await,
                _ => blueprint::get_or_build(&st, &root, true).await,
            }
        });
        waiting.await.unwrap();
        f.state.orchestrator.shut_down();
        let refused = asking.await.unwrap().unwrap_err();
        assert_eq!((refused.code, refused.message.as_str()), (Some("LOCAL_PROJECT_IN_USE"), "程序正在退出，没有读取。"), "{tool}");
        drop(writer);
        f.end().await;
    }
}

/// 非阻断 3：begin_reading_in 先登记 ACTIVE_READERS 再拿 OS 锁，中间窗口同进程写方绝不误报 OtherProcess。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb3_begin_reading_registers_before_os_lock_never_misreports_other_process() {
    let mut w = world("lkr1s-nb3-order").await;
    let user = util::test_dir("lkr1s-nb3-order-user");
    put_file(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let data = w.data.to_path_buf();

    let observed = Arc::new(std::sync::Mutex::new(None));
    let observed_hook = observed.clone();
    let data_hook = data.clone();
    let id_hook = id.clone();
    // 在 lock::reading 成功拿到 OS 锁的瞬间（尚未返回给调用方），同进程写方立即探查：
    // 必须识别为 ReadersBusy::Local(["正在规划"])，绝不能误报 OtherProcess！
    test_hooks::set_after_reading_lock(&id, move || {
        let busy = try_no_readers_now(&data_hook, &id_hook).unwrap().unwrap_err();
        *observed_hook.lock().unwrap() = Some(busy);
    });

    let reading = begin_reading_in(None, &data, &id, ReaderKind::Planning).await.unwrap();
    let seen = observed.lock().unwrap().take().expect("hook must have run");
    assert_eq!(seen, ReadersBusy::Local(vec!["正在规划"]), "must report local reader, never OtherProcess: {seen:?}");
    drop(reading);
    assert!(!has_local_readers(&data, &id));
}

/// 非阻断 2、4：wait_no_readers 与 begin_reading_in 等待期间均可被会话“停止”与关机立即打断，话属实且无残留状态。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_nb2_nb4_stop_and_shutdown_interrupt_wait_no_readers_and_begin_reading() {
    // A. wait_no_readers 等待期间收到会话“停止” -> 立即返回 stopping::NOT_STARTED，不留锁。
    {
        let f = Fixture::new("lkr1s-nb2-stop").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Compact).await.unwrap();
        let waiting = test_hooks::on_wait(&id);
        let asked = Asked::now(&f.state, &f.session);
        let st = f.state.clone();
        let folder = user_str.clone();
        let waiter = tokio::spawn(async move { stopping::on_behalf(asked, hold(&st, &folder)).await });
        waiting.await.unwrap();
        f.state.orchestrator.registry().stops.stop(&f.session);
        let err = waiter.await.unwrap().err().expect("stop must interrupt wait_no_readers");
        assert_eq!(err, stopping::NOT_STARTED);
        assert!(!holds_no_readers(&f.data, &id));
        drop(reading);
        f.end().await;
    }

    // B. begin_reading_in 等待期间收到会话“停止” -> 立即返回属实错误，ACTIVE_READERS 零残留。
    {
        let f = Fixture::new("lkr1s-nb4-stop").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        let writer = hold(&f.state, &user_str).await.unwrap().unwrap();
        let waiting = test_hooks::on_reading_wait(&id);
        let asked = Asked::now(&f.state, &f.session);
        let st = f.state.clone();
        let folder = user_str.clone();
        let reader_task =
            tokio::spawn(async move { stopping::on_behalf(asked, reading_folder_as(&st, &folder, ReaderKind::Planning)).await });
        waiting.await.unwrap();
        f.state.orchestrator.registry().stops.stop(&f.session);
        let err = reader_task.await.unwrap().expect_err("stop must interrupt begin_reading_in");
        assert_eq!(err, "开始之前你点了停止，没有读取。");
        assert!(!has_local_readers(&f.data, &id));
        drop(writer);
        f.end().await;
    }

    // C. begin_reading_in（经 reading_mirror_in）等待期间收到关机 -> 立即返回属实错误，ACTIVE_READERS 零残留。
    {
        let f = Fixture::new("lkr1s-nb4-shut").await;
        let id = project_id_of(&f.mirror);
        let user_str = f.user.to_string_lossy().into_owned();
        let writer = hold(&f.state, &user_str).await.unwrap().unwrap();
        let waiting = test_hooks::on_reading_wait(&id);
        let st = f.state.clone();
        let mirror = f.mirror.clone();
        let reader_task = tokio::spawn(async move { reading_mirror_in(&st, &mirror, ReaderKind::CodeIndex).await });
        waiting.await.unwrap();
        f.state.orchestrator.shut_down();
        let err = reader_task.await.unwrap().expect_err("shutdown must interrupt reading_mirror_in");
        assert_eq!(err, "程序正在退出，没有读取。");
        assert!(!has_local_readers(&f.data, &id));
        drop(writer);
        f.end().await;
    }
}

/// 盲区 M2：hold_or_keep 无读方路径必须保留 NoReadersGuard，持锁期间挡住新读方与 .cli.lock。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_m2_hold_or_keep_no_reader_keeps_no_readers_guard() {
    let mut w = world("lkr1s-m2").await;
    let user = util::test_dir("lkr1s-m2-user");
    put_file(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let user_str = user.to_string_lossy().into_owned();

    let (held, skip) = hold_or_keep(&w.state, &user_str).await.unwrap().expect("local project");
    assert!(skip.is_none(), "no reader active");
    assert!(holds_no_readers(&w.data, &id), "hold_or_keep must retain NoReadersGuard when no reader active");
    assert!(lock::reading(&w.data, &id).unwrap().is_none(), "concurrent reader must be blocked by NoReadersGuard");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "concurrent cli lock probe must be blocked by NoReadersGuard");
    drop(held);
    assert!(!holds_no_readers(&w.data, &id));
    assert!(lock::reading(&w.data, &id).unwrap().is_some());
}

/// 盲区 M3：跳过同步分支在判断之后到注册完成之前必须一直占着 `<project>.lock`（不得提前丢弃 Hold）。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_m3_skip_sync_dispatch_holds_project_lock_until_registered() {
    let f = Fixture::new("lkr1s-m3").await;
    let id = project_id_of(&f.mirror);
    let user_str = f.user.to_string_lossy().into_owned();
    let (_folder, reading) = reading_folder_as(&f.state, &user_str, ReaderKind::Planning).await.unwrap();
    let (arrived, resume) = test_hooks::pause_dispatch("run_m3_lock", DispatchAt::Checked);
    let st = f.state.clone();
    let sid = f.session.clone();
    let bg = tokio::spawn(async move {
        let mut locked = Map::new();
        locked.insert("t1".into(), json!("codex"));
        let opts = DispatchOptions {
            run_id: "run_m3_lock".into(),
            locked,
            allow_auto_publish: false,
            way: Some(Way::Mention),
            ..Default::default()
        };
        dispatch(&st, &sid, &[task()], "M3测试", opts).await
    });
    arrived.await.unwrap();
    // 跳过同步分支仍必须持有 <project>.lock，直到 dispatch 注册并标好 run 返回。
    assert!(lock::project(&f.data, &id).unwrap().is_none(), "skip-sync dispatch must keep holding <project>.lock until run is registered");
    let _ = resume.send(());
    bg.await.unwrap().unwrap();
    // dispatch 返回后释放 <project>.lock。
    assert!(lock::project(&f.data, &id).unwrap().is_some(), "<project>.lock released after dispatch returns");
    drop(reading);
    f.end().await;
}

/// 盲区 M5：code_index::index() 必须真正申请并持有 reading_mirror_in 读锁，遇写方独占时返回 409 LOCAL_PROJECT_IN_USE。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_m5_code_index_acquires_reading_mirror_and_is_blocked_by_writer() {
    let mut w = world("lkr1s-m5").await;
    let user = util::test_dir("lkr1s-m5-user");
    put_file(&user, "src/app.ts", b"export const answer = 42;\n");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");
    let user_str = user.to_string_lossy().into_owned();
    let mirror_str = mirror.to_string_lossy().into_owned();

    let writer = hold(&w.state, &user_str).await.unwrap().unwrap();
    let err = crate::code_index::index(&w.state, &mirror_str, true).await.unwrap_err();
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(err.code, Some("LOCAL_PROJECT_IN_USE"));
    drop(writer);

    let ok = crate::code_index::index(&w.state, &mirror_str, true).await.unwrap();
    assert!(ok["totalFiles"].as_i64().unwrap_or(0) >= 1, "index succeeds once writer releases: {ok}");
}

/// 盲区 M6：compact_session 与 fast_inference 必须持有读锁，写方独占时拒绝读取副本不启动摘要推理。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_m6_compact_session_and_fast_inference_respect_reader_lock() {
    let f = Fixture::new("lkr1s-m6").await;
    let mirror_str = f.mirror.to_string_lossy().into_owned();

    // 主控是一个不存在的程序：没被读锁挡住的话也起不来，绝不会碰到本机装着的命令行。
    *f.state.cli_store.write().unwrap() =
        vec![cli_agent("claude", "Claude", "/fixture/claude"), cli_agent("codex", "Codex", "/fixture/codex")];

    // 1) fast_inference：写方持锁时停在 reading_mirror_in 等读锁（钩子为证），等不到就不启动命令行。
    let id = project_id_of(&f.mirror);
    // 只占读锁、不占命令行锁：去掉读锁的话它会一路走到启动命令行，而不是卡在另一把锁上。
    let writer = lock::no_readers(&f.data, &id).unwrap().unwrap();
    let mut waited = test_hooks::on_reading_wait(&id);
    assert!(compact::fast_inference(&f.state, &f.session, &mirror_str, "claude", ("sys", "user"), false).await.is_none());
    assert_eq!(waited.try_recv(), Ok(()), "fast_inference MUST wait for the reader lock while a writer has the copy");

    // 2) compact_session：向会话写入足够多消息触发压缩，确认 compact_session 经过 reading_folder_as 时撞上写方锁。
    let sid2 = f.session.clone();
    f.state
        .db
        .call(move |conn| {
            for i in 0..20 {
                crate::orchestrator::store::add_message(
                    conn,
                    &sid2,
                    ("user", "用户"),
                    "USER_TEXT",
                    &format!("第 {i} 条对话内容，用于触发 compact_session 摘要检查点压缩。"),
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let mut waited = test_hooks::on_reading_wait(&id);
    let report = compact::compact_session(&f.state, &f.session, true, false).await;
    assert_eq!(waited.try_recv(), Ok(()), "compact_session MUST acquire reading_folder_as(Compact)");
    assert!(report.compacted, "deterministic checkpoint still saved even when refinement skipped");
    drop(writer);
    f.end().await;
}

/// 盲区 M10：NoReadersGuard 释放顺序必须是先 `_no_cli` 后 `_no_readers`。
#[tokio::test(flavor = "multi_thread")]
async fn lkr1s_m10_no_readers_guard_drops_cli_before_readers() {
    let mut w = world("lkr1s-m10").await;
    let user = util::test_dir("lkr1s-m10-user");
    put_file(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();

    let guard = try_no_readers_now(&w.data, &id).unwrap().unwrap();
    test_hooks::start_guard_drop_capture(&id);
    drop(guard);
    let drops = test_hooks::take_guard_drops(&id);
    assert_eq!(drops, vec!["cli", "readers"], "NoReadersGuard must drop _no_cli before _no_readers: {drops:?}");
}
