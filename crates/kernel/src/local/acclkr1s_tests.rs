//! ACCLKR1S：独立复验“有人在读”线第二轮返修。
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;
use serde_json::{Map, Value, json};

use super::*;
use crate::local::publish::{self, Landing};
use crate::local::registry;
use crate::orchestrator::dispatch::{DispatchOptions, dispatch};
use crate::orchestrator::local_run_tests::{Fixture, files, git, task};
use crate::orchestrator::{approve, recovery, recovery_ops, runs, shown, stopping};
use crate::org::effective::Way;
use crate::repo;

const READERS: [&str; 4] = ["正在规划", "正在建立或读取代码索引", "正在整理对话摘要", "主控命令行正在读取程序里保存的那一份"];

/// Someone who reads the copy, by the words the user is told: the last one as another process has it, by the lock alone.
async fn read_as(f: &Fixture, who: &str) -> Box<dyn std::any::Any + Send> {
    let kind = match who {
        "正在规划" => ReaderKind::Planning,
        "正在建立或读取代码索引" => ReaderKind::CodeIndex,
        "正在整理对话摘要" => ReaderKind::Compact,
        _ => return Box::new(lock::cli_shared(&f.data, &project_id_of(&f.mirror)).unwrap()),
    };
    Box::new(reading_folder_as(&f.state, &f.user.to_string_lossy(), kind).await.unwrap())
}

async fn mention_with(f: &Fixture, run_id: &str, task: Value) -> Result<(), String> {
    let locked = Map::from_iter([(task["id"].as_str().unwrap().to_string(), task["agentId"].clone())]);
    let opts = DispatchOptions { run_id: run_id.into(), locked, way: Some(Way::Mention), ..Default::default() };
    dispatch(&f.state, &f.session, &[task], "acclkr1s", opts).await
}

async fn mention(f: &Fixture, run_id: &str) -> Result<(), String> {
    mention_with(f, run_id, task()).await
}

async fn mcp(f: &Fixture) -> Result<(), String> {
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [&sid])?)).await.unwrap();
    let args = json!({"agent_id": "codex", "task_title": "改说明", "execution_spec": "改 说明.txt", "target_files": ["说明.txt"]});
    crate::mcp::tools::dispatch_worker(&f.state, &args, &f.session).await.map(drop).map_err(|e| e.message)
}

async fn told(f: &Fixture) -> Vec<String> {
    let sid = f.session.clone();
    let all = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    all.iter().filter_map(|m| m["content"].as_str()).filter(|c| c.contains("这次派工用的是")).map(str::to_string).collect()
}

/// Every run is over and forgotten, its candidate gone.
async fn over(f: &Fixture) {
    for (run, ctl) in f.state.orchestrator.registry().all() {
        let candidate = run.lock().await.integration.clone();
        if let Some(candidate) = candidate {
            let _ = candidate.close(false).await;
        }
        f.state.orchestrator.registry().remove(&ctl.run_id);
        let id = ctl.run_id.clone();
        let mut stored = f.run(&id).await.unwrap();
        (stored["phase"], stored["cancelled"]) = (json!("ENDED"), json!(true));
        f.state.db.call(move |conn| runs::save_run(conn, &id, &stored)).await.unwrap();
    }
}

fn candidate_of(run: &Value) -> PathBuf {
    PathBuf::from(run["candidatePath"].as_str().unwrap())
}

/// What the member of the live run `run_id` did in its candidate comes in and passes its review.
async fn deliver(f: &Fixture, run_id: &str, work: impl FnOnce(&Path)) -> (Value, Arc<crate::orchestrator::git_run::RunIntegration>) {
    let run = f.run(run_id).await.unwrap();
    let candidate = candidate_of(&run);
    work(&candidate);
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "member"]).await;
    let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
    let (live, _) = f.state.orchestrator.registry().run(run_id).unwrap();
    let prev = live.lock().await.integration.clone().unwrap();
    f.state.orchestrator.registry().remove(run_id);
    let base = crate::orchestrator::git_run::Base {
        workspace: prev.workspace.to_string_lossy().into_owned(),
        repository: prev.repository.clone(),
        original_branch: prev.original_branch.clone(),
        original_sha: prev.original_head.clone(),
    };
    let made = crate::orchestrator::git_run::RunIntegration::reconnect(&base, &candidate, &prev.candidate_branch, &sha).await.unwrap();
    let mut reviewed = run;
    (reviewed["phase"], reviewed["settled"]) = (json!("REVIEWED"), json!(true));
    (reviewed["candidateSha"], reviewed["publishIntent"]) = (json!(sha), json!(sha));
    reviewed["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["ok"]});
    let (id, stored) = (run_id.to_string(), reviewed);
    let saved = f.state.db.call(move |conn| runs::save_run(conn, &id, &stored)).await.unwrap();
    (saved, Arc::new(made))
}

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let mut mklink = std::process::Command::new("cmd");
    mklink.args(["/c", "mklink", "/J"]).arg(link).arg(target).stdin(std::process::Stdio::null());
    assert!(mklink.creation_flags(0x0800_0000).output().unwrap().status.success()); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// 第 1 问：副本本身出了毛病的各种情形，有没有读方答案是否一样（@成员 和 MCP 两个入口）。不一样的只有 `differs` 里这几种，
/// 都是“更新副本”才会碰到的毛病：有读方时不更新，所以碰不到（`head-broken` 登记之后才发现，见第 3 问）。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q1_a_copy_that_is_not_in_order_with_and_without_a_reader() {
    let mut differ = Vec::new();
    for case in ["unclean", "index-lock", "no-git", "copy-is-link", "head-broken", "other-branch", "lists-dir", "exclude-dir"] {
        // The four worlds of a case share nothing: at once, for the time it takes.
        let four = [("@", false), ("@", true), ("mcp", false), ("mcp", true)];
        let answers = join_all(four.map(|(entry, reader)| async move {
            let f = Fixture::new(&format!("acclkr1s-q1-{case}")).await;
            let held = if reader { Some(read_as(&f, "正在规划").await) } else { None };
            let git_dir = f.mirror.join(".git");
            let away = f.data.join("away");
            match case {
                "unclean" => {
                    fs::write(f.mirror.join("说明.txt"), "半份\r\n").unwrap();
                    fs::write(f.mirror.join("残留.txt"), "残留\n").unwrap();
                }
                "index-lock" => fs::write(git_dir.join("index.lock"), "").unwrap(),
                "no-git" => fs::rename(&git_dir, &away).unwrap(),
                "copy-is-link" => {
                    fs::rename(&f.mirror, &away).unwrap();
                    link_dir(&f.mirror, &away);
                }
                "head-broken" => fs::write(git_dir.join("HEAD"), "ref: refs/heads/nowhere\n").unwrap(),
                "other-branch" => drop(git(&f.mirror, &["checkout", "-q", "-b", "other"]).await),
                "lists-dir" => {
                    let _ = fs::remove_file(git_dir.join("agentoffice-no-ignores"));
                    fs::create_dir_all(git_dir.join("agentoffice-no-ignores")).unwrap();
                }
                _ => {
                    let _ = fs::remove_file(git_dir.join("info").join("exclude"));
                    fs::create_dir_all(git_dir.join("info").join("exclude")).unwrap();
                }
            }
            let answer = if entry == "@" { mention(&f, "run_q1").await } else { mcp(&f).await };
            let answer = answer.map_err(|e| e.replace(&*f.data.to_string_lossy(), "DATA").replace(&project_id_of(&f.mirror), "ID"));
            let runs = f.state.orchestrator.registry().all().len();
            eprintln!("Q1 | {case} | {entry} | reader {reader} | {answer:?} | live runs {runs} | notices {}", told(&f).await.len());
            drop(held);
            over(&f).await;
            if case == "copy-is-link" {
                fs::remove_dir(&f.mirror).or_else(|_| fs::remove_file(&f.mirror)).unwrap();
            }
            f.end().await;
            answer
        }))
        .await;
        for (entry, of) in ["@", "mcp"].into_iter().zip(answers.chunks(2)) {
            if of[0] != of[1] {
                differ.push(format!("{case} {entry} {} {}", of[0].is_ok(), of[1].is_ok()));
            }
        }
    }
    let differs = [("index-lock", true), ("head-broken", true), ("lists-dir", false), ("exclude-dir", true)];
    let wanted: Vec<String> =
        differs.iter().flat_map(|(case, goes)| ["@", "mcp"].map(|entry| format!("{case} {entry} false {goes}"))).collect();
    assert_eq!(differ, wanted);
}

/// 第 1 问：同意过的大文件夹，有读方时照样能派，不能因为多看了一眼就多拦。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q1_a_large_folder_the_user_agreed_to_is_not_refused_for_a_reader() {
    let f = Fixture::new("acclkr1s-q1-agreed").await;
    crate::local::routes::tests::limit(&f.user, 1, 50);
    let refused = mention(&f, "run_not_agreed").await.unwrap_err();
    assert!(refused.contains("超出了你同意过的大小"), "{refused}");
    let project = find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let yes = crate::local::scan::UserApproval::recorded(10, 1 << 20, "h".into());
    f.state.db.call(move |conn| Ok(registry::record_size_consent(conn, &project, &yes, 1)?)).await.unwrap();
    let _reading = read_as(&f, "正在规划").await;
    mention(&f, "run_agreed").await.unwrap();
    assert_eq!(told(&f).await.len(), 1);
    f.end().await;
}

/// 第 1 问：有读方时那一眼（`may_sync` 一路）在副本里一个字节、一个时间都不动，`.git` 里也是。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q1_the_look_with_a_reader_writes_nothing_at_all() {
    let f = Fixture::new("acclkr1s-q1-look").await;
    fs::write(f.user.join("说明.txt"), "用户新改\r\n").unwrap();
    fs::write(f.mirror.join("残留.txt"), "残留\n").unwrap();
    let _reading = read_as(&f, "正在规划").await;
    let started = Arc::new(Mutex::new(Vec::new()));
    let (seen, under) = (started.clone(), f.data.to_path_buf());
    let _watch = crate::worktree::started::before_each(move |cwd, args| {
        if cwd.starts_with(&under) {
            seen.lock().unwrap().push(args.join(" "));
        }
    });
    let before = files(&f.mirror);
    let (hold, skip) = hold_or_keep(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    hold.check_kept(&f.state, &skip.expect("someone reads").0).await.unwrap();
    assert_eq!(files(&f.mirror), before);
    assert_eq!(*started.lock().unwrap(), Vec::<String>::new(), "no git command either");
    drop(hold);
    f.end().await;
}

/// 第 1 问：副本里有残留、又有读方时照派：成员拿到的是提交里的内容，残留不进候选；读方走后下一次照常收拾。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q1_leftovers_in_the_copy_reach_no_member_and_are_put_in_order_later() {
    let f = Fixture::new("acclkr1s-q1-left").await;
    fs::write(f.mirror.join("说明.txt"), "半份\r\n").unwrap();
    fs::write(f.mirror.join("残留.txt"), "残留\n").unwrap();
    let reading = read_as(&f, "主控命令行正在读取程序里保存的那一份").await;
    mention(&f, "run_left").await.unwrap();
    let candidate = candidate_of(&f.run("run_left").await.unwrap());
    assert_eq!(fs::read_to_string(candidate.join("说明.txt")).unwrap(), "第一版\r\n");
    assert!(!candidate.join("残留.txt").exists());
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "半份\r\n", "untouched while someone reads");
    drop(reading);
    over(&f).await;
    mention(&f, "run_after").await.unwrap();
    assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "第一版\r\n");
    assert!(!f.mirror.join("残留.txt").exists());
    f.end().await;
}

/// 第 2 问：点名一个没有装的成员、已经结束过的同一个 run_id 再来一次：那句话最多一次，没有成员拿到东西就没有。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q2_the_sentence_with_a_missing_member_and_for_a_run_that_is_over() {
    let f = Fixture::new("acclkr1s-q2").await;
    let _reading = read_as(&f, "正在规划").await;
    mention(&f, "run_again").await.unwrap();
    assert_eq!(told(&f).await.len(), 1);
    over(&f).await;
    let again = mention(&f, "run_again").await;
    eprintln!("Q2 same id after its end: {again:?}, notices {}", told(&f).await.len());
    assert_eq!(told(&f).await.len(), 1, "a run is told of once: {again:?}");
    over(&f).await;
    let mut other = task();
    other["agentId"] = json!("ghost");
    let ghost = mention_with(&f, "run_ghost", other).await;
    let stored = f.run("run_ghost").await;
    eprintln!("Q2 ghost: {ghost:?}, phase {:?}, notices {:?}", stored.map(|r| r["phase"].clone()), told(&f).await.len());
    f.end().await;
}

/// 第 2 问：真导入一次之后，那句话里的时间是导入的本地时间，不是“上次导入时”。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q2_the_time_after_a_real_import() {
    let mut w = crate::local::routes::tests::world("acclkr1s-q2-time").await;
    let user = crate::util::test_dir("acclkr1s-q2-time-user");
    fs::write(user.join("a.txt"), "v1").unwrap();
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let row = w.state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await.unwrap().unwrap();
    let at = row.last_sync_at.expect("an import is a sync");
    let shown = chrono::Local.timestamp_millis_opt(at).unwrap().format("%Y-%m-%d %H:%M").to_string();
    let _reading = lock::reading(&w.data, &row.id).unwrap().unwrap();
    let (_hold, skip) = hold_or_keep(&w.state, &user.to_string_lossy()).await.unwrap().unwrap();
    let note = skip.unwrap().1;
    assert!(note.starts_with(&format!("这次派工用的是 {shown} 程序里保存的那一份")), "{note}");
}

async fn ignore(f: &Fixture, rules: &[&str]) {
    let (id, rules) = (project_id_of(&f.mirror), rules.iter().map(|r| r.to_string()).collect::<Vec<_>>());
    f.state
        .db
        .call(move |conn| {
            let row = registry::get(conn, &id)?.unwrap();
            Ok(registry::set_rules(conn, &id, &rules, &row.limits)?)
        })
        .await
        .unwrap();
}

/// 第 3 问（一）：用户刚改了忽略规则、又有读方：成员看得到刚忽略的文件，改了会不会写回；刚取消忽略的文件成员新建了收不收得到。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q3_rules_changed_while_someone_reads() {
    for reader in [false, true] {
        let f = Fixture::new("acclkr1s-q3-rules").await;
        fs::write(f.user.join("口令.txt"), "口令一\n").unwrap();
        fs::write(f.user.join("草稿.txt"), "用户草稿\n").unwrap();
        ignore(&f, &["草稿.txt", "产物.txt"]).await;
        mention(&f, "run_seed").await.unwrap();
        over(&f).await;
        assert!(f.mirror.join("口令.txt").exists() && !f.mirror.join("草稿.txt").exists());

        ignore(&f, &["口令.txt"]).await;
        let held = if reader { Some(read_as(&f, "正在规划").await) } else { None };
        mention(&f, "run_rules").await.unwrap();
        drop(held);
        let candidate = candidate_of(&f.run("run_rules").await.unwrap());
        let (secret, draft) = (candidate.join("口令.txt").exists(), candidate.join("草稿.txt").exists());
        let (run, integration) = deliver(&f, "run_rules", |c| {
            fs::write(c.join("说明.txt"), "成员版\r\n").unwrap();
            fs::write(c.join("产物.txt"), "成员产物\n").unwrap();
            if secret {
                fs::write(c.join("口令.txt"), "成员改口令\n").unwrap();
            }
        })
        .await;
        let names = git(&candidate, &["show", "--name-only", "--format=", "HEAD"]).await;
        let landed = publish::land(&f.state, &integration, &run, None, async { None }, || false).await;
        let (done, record) = match landed {
            Landing::Done(r) => (true, r),
            Landing::Waiting(r) => (false, r),
            Landing::NotAllowed(why) => panic!("nobody was asked: {why:?}"),
        };
        eprintln!(
            "Q3a reader {reader}: member sees 口令 {secret}, 草稿 {draft}; collected [{}]; landed {done} {} | user 口令 {:?}, 产物 {}; notices {:?}",
            names.replace('\n', ","),
            record["message"],
            fs::read_to_string(f.user.join("口令.txt")).unwrap(),
            f.user.join("产物.txt").exists(),
            told(&f).await
        );
        assert_eq!(fs::read_to_string(f.user.join("草稿.txt")).unwrap(), "用户草稿\n");
        let _ = integration.close(false).await;
        f.end().await;
    }
}

/// 第 3 问（二）：登记之后才发现副本的提交坏了：没有成员开工，不要钱，不留等着的事，锁都放掉，修好后立刻能再派。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q3_a_broken_commit_found_after_registration_costs_nothing_and_leaves_nothing() {
    let f = Fixture::new("acclkr1s-q3-broken").await;
    let id = project_id_of(&f.mirror);
    let mut events = f.state.hub.tap_for_test();
    let head = f.mirror.join(".git").join("HEAD");
    let saved = fs::read(&head).unwrap();
    let reading = read_as(&f, "正在规划").await;
    fs::write(&head, "ref: refs/heads/nowhere\n").unwrap();
    mention(&f, "run_broken").await.unwrap();
    let last = loop {
        let event = events.recv().await.unwrap();
        if event["type"] == "MESSAGE_ADDED" && event["message"]["type"] == "EXECUTION_FEEDBACK" {
            break event["message"]["content"].as_str().unwrap().to_string();
        }
    };
    let run = f.run("run_broken").await.unwrap();
    eprintln!("Q3b phase {} calls {} attempts {} said {last}", run["phase"], run["calls"], run["attempts"]);
    assert_eq!(run["phase"], "BLOCKED");
    assert!(run["attempts"].as_array().is_none_or(Vec::is_empty) && run["calls"].as_array().is_none_or(Vec::is_empty), "{run}");
    assert!(told(&f).await.is_empty());
    let project = find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    assert!(undecided(&f.state, &project).await.unwrap().is_empty());
    assert!(lock::project(&f.data, &id).unwrap().is_some());
    fs::write(&head, saved).unwrap();
    drop(reading);
    mention(&f, "run_fixed").await.unwrap();
    assert_eq!(f.run("run_fixed").await.unwrap()["phase"], "RUNNING");
    f.end().await;
}

/// 第 4 问：任务 A 占着“没有读方”时，别的任务一个写方入口都进不来；A 放手之前 B 拿不到。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q4_nobody_rides_on_the_guard_of_another() {
    let f = Fixture::new("acclkr1s-q4").await;
    let (id, folder) = (project_id_of(&f.mirror), f.user.to_string_lossy().into_owned());
    let project = find(&f.state, &folder).await.unwrap().unwrap();
    let a = hold(&f.state, &folder).await.unwrap().unwrap();
    assert!(holds_no_readers(&f.data, &id));
    assert!(turn(&f.mirror).try_lock_owned().is_err(), "the lock inside the process");
    assert!(lock::project(&f.data, &id).unwrap().is_none(), "<id>.lock");
    assert!(claim(&f.state, &project, false).await.is_err() && claim(&f.state, &project, true).await.is_err());
    let order = Arc::new(Mutex::new(Vec::new()));
    let (st, key, log) = (f.state.clone(), folder.clone(), order.clone());
    let b = tokio::spawn(async move {
        let held = hold(&st, &key).await.unwrap().unwrap();
        log.lock().unwrap().push("b in");
        held.sync(&st).await.unwrap();
    });
    for _ in 0..20 {
        let _ = find(&f.state, &folder).await.unwrap();
    }
    a.sync(&f.state).await.unwrap();
    order.lock().unwrap().push("a out");
    drop(a);
    b.await.unwrap();
    assert_eq!(*order.lock().unwrap(), ["a out", "b in"]);
    assert!(!holds_no_readers(&f.data, &id));
    f.end().await;
}

/// 第 5 问：照旧副本派出去的一轮写回：两边都改、只有用户改、用户删了成员改的、两边新建同名。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q5_a_result_made_on_the_old_copy_never_takes_the_place_of_the_users_files() {
    let f = Fixture::new("acclkr1s-q5").await;
    fs::write(f.user.join("要删.txt"), "旧\n").unwrap();
    mention(&f, "run_seed").await.unwrap();
    over(&f).await;
    let reading = read_as(&f, "正在整理对话摘要").await;
    fs::write(f.user.join("说明.txt"), "用户改\r\n").unwrap();
    fs::write(f.user.join("别的.txt"), "用户改别的\n").unwrap();
    fs::remove_file(f.user.join("要删.txt")).unwrap();
    fs::write(f.user.join("同名.txt"), "用户新建\n").unwrap();
    mention(&f, "run_old").await.unwrap();
    drop(reading);
    let (run, integration) = deliver(&f, "run_old", |c| {
        for (name, text) in [("说明.txt", "成员改\r\n"), ("要删.txt", "成员改\n"), ("同名.txt", "成员新建\n"), ("只有成员.txt", "新\n")]
        {
            fs::write(c.join(name), text).unwrap();
        }
    })
    .await;
    let before = files(&f.user);
    let Landing::Waiting(record) = publish::land(&f.state, &integration, &run, None, async { None }, || false).await else {
        panic!("conflicts")
    };
    assert_eq!(record["state"], "conflict", "{record}");
    let mut paths: Vec<&str> = record["conflicts"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect();
    paths.sort_unstable();
    let mut wanted = ["说明.txt", "要删.txt", "同名.txt"];
    wanted.sort_unstable();
    assert_eq!(paths, wanted, "{record}");
    assert_eq!(files(&f.user), before, "nothing of the folder was touched");
    // What the recovery list offers for the result of a mention, which nobody approved.
    let seen = recovery::inspect(&f.state, &run, &[], false).await.unwrap().preview;
    eprintln!("Q5 a mention's result in the recovery list: actions {} reason {}", seen["actions"], seen["reason"]);
    integration.close(false).await.unwrap();
    f.end().await;
}

async fn yes(f: &Fixture, run_id: &str, action: &str, key: &str) -> Value {
    let run = f.run(run_id).await.unwrap();
    let of = run.clone();
    let shown = f.state.db.call(move |conn| shown::write_back(conn, &of)).await.unwrap();
    json!({"action": action, "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": key, "shown": shown})
}

/// 第 6 问：批准、恢复区“继续” × 四种读方：挡下时卡片 / 记录都在，话说得出是谁在读，同样的点击再来一次就成。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q6_approve_and_go_on_with_every_reader() {
    join_all(READERS.map(|who| async move {
        let f = Fixture::new("acclkr1s-q6-start").await;
        let id = project_id_of(&f.mirror);
        f.card("plan_m", json!({})).await;
        let card = shown::plan_card(&f.state, &f.session, "plan_m", None, &Value::Null).await.unwrap();
        let click = json!({"planId": "plan_m", "revisionCount": 0, "shown": card["digest"]});
        test_hooks::set_readers_wait(&id, Duration::from_millis(50));
        let reading = read_as(&f, who).await;
        let refused = approve::approve(&f.state, &f.session, &click).await.unwrap_err().message;
        eprintln!("Q6 | approve | {who} | {refused}");
        assert!(refused.contains(who), "{refused}");
        assert_eq!(f.plan("plan_m").await["status"], "PENDING");
        assert!(f.run("run_plan_m").await.is_none() && f.state.orchestrator.registry().all().is_empty());
        drop(reading);
        approve::approve(&f.state, &f.session, &click).await.unwrap();

        // The program is started again: the run waits for its user.
        let (live, _) = f.state.orchestrator.registry().run("run_plan_m").unwrap();
        let candidate = live.lock().await.integration.clone().unwrap();
        drop(live);
        f.state.orchestrator.registry().remove("run_plan_m");
        let mut begun = f.run("run_plan_m").await.unwrap();
        begun["cardBefore"] = Value::Null; // as once a member has been at work
        f.state.db.call(move |conn| runs::save_run(conn, "run_plan_m", &begun)).await.unwrap();
        assert_eq!(f.state.db.call(runs::recover).await.unwrap(), 1);
        let agents = f.state.agents(None).await.unwrap();
        for round in ["blocked", "free"] {
            let run = f.run("run_plan_m").await.unwrap();
            assert_eq!(run["phase"], "INTERRUPTED", "{run}");
            let seen = recovery::inspect(&f.state, &run, &agents, false).await.unwrap().preview;
            assert!(seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
            let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
                "idempotencyKey": format!("k-{round}"), "shown": seen["shown"]});
            let reading = if round == "blocked" { Some(read_as(&f, who).await) } else { None };
            let answer = recovery_ops::confirm(&f.state, &f.session, "run_plan_m", &go).await.map_err(|e| e.message);
            eprintln!("Q6 | go on, {round} | {who} | {answer:?}");
            if round == "blocked" {
                assert!(answer.unwrap_err().contains(who));
                assert!(f.state.orchestrator.registry().all().is_empty());
            } else {
                answer.unwrap();
            }
            drop(reading);
        }
        assert_eq!(f.run("run_plan_m").await.unwrap()["phase"], "RUNNING");
        assert_eq!(f.state.orchestrator.registry().all().len(), 1, "started once");
        test_hooks::clear_readers_wait(&id);
        drop(candidate);
        f.end().await;
    }))
    .await;
}

/// 第 6 问：自动写回、点“写回文件夹”、逐份覆盖、撤销、启动收拾 × 四种读方。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q6_every_way_a_result_lands_with_every_reader() {
    join_all(READERS.map(|who| async move {
        let f = Fixture::new("acclkr1s-q6-land").await;
        let id = project_id_of(&f.mirror);
        let mine = || fs::read_to_string(f.user.join("说明.txt")).unwrap();
        let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_l", "成员版\r\n").await;
        test_hooks::set_readers_wait(&id, Duration::from_millis(50));

        let reading = read_as(&f, who).await;
        let Landing::Waiting(record) = publish::land(&f.state, &integration, &run, None, async { None }, || false).await else {
            panic!("{who}")
        };
        eprintln!("Q6 | auto write-back | {who} | {} {}", record["state"], record["message"]);
        assert!(record["state"] == "failed" && record["message"].as_str().unwrap().contains(who), "{record}");

        let ask = yes(&f, &run_id, "publish", "k1").await;
        let refused = recovery_ops::confirm(&f.state, &f.session, &run_id, &ask).await.unwrap_err().message;
        eprintln!("Q6 | write back | {who} | {refused}");
        assert!(refused.contains(who) && mine() == "第一版\r\n", "{refused}");
        assert_eq!(f.run(&run_id).await.unwrap()["phase"], "REVIEWED");
        drop(reading);

        fs::write(f.user.join("说明.txt"), "用户改\r\n").unwrap();
        let ask = yes(&f, &run_id, "publish", "k2").await;
        assert_eq!(recovery_ops::confirm(&f.state, &f.session, &run_id, &ask).await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let view = crate::local::conflict_view::conflict_content(&f.state, &f.session, &run_id, "说明.txt").await.unwrap();
        let mut ask = yes(&f, &run_id, "overwrite", "k3").await;
        ask["decisions"] = json!([{"path": "说明.txt", "choice": "useMember", "seen": view["seen"]}]);
        let reading = read_as(&f, who).await;
        let refused = recovery_ops::confirm(&f.state, &f.session, &run_id, &ask).await.unwrap_err().message;
        eprintln!("Q6 | overwrite | {who} | {refused}");
        assert!(refused.contains(who) && mine() == "用户改\r\n", "{refused}");
        drop(reading);
        recovery_ops::confirm(&f.state, &f.session, &run_id, &ask).await.unwrap();
        assert_eq!(mine(), "成员版\r\n");

        let done = f.run(&run_id).await.unwrap();
        let ask = json!({"revision": done["revision"], "writeBackId": done["writeBack"]["id"]});
        let reading = read_as(&f, who).await;
        let refused = recovery_ops::undo_write_back(&f.state, &f.session, &run_id, &ask).await.unwrap_err();
        eprintln!("Q6 | undo | {who} | {refused}");
        assert!(refused.contains(who) && mine() == "成员版\r\n", "{refused}");
        assert_eq!(f.run(&run_id).await.unwrap(), done);
        drop(reading);
        recovery_ops::undo_write_back(&f.state, &f.session, &run_id, &ask).await.unwrap();
        assert_eq!(mine(), "用户改\r\n");
        test_hooks::clear_readers_wait(&id);
        let _ = integration.close(false).await;
        f.end().await;
    }))
    .await;
}

/// 第 6 问：结果已在文件夹里、副本还没跟上，程序重新打开时 × 四种读方：挡下时什么都不丢，下次再收拾就好。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q6_the_start_of_the_program_with_every_reader() {
    join_all(READERS.map(|who| async move {
        let f = Fixture::new("acclkr1s-q6-open").await;
        let id = project_id_of(&f.mirror);
        let (run_id, run, integration) = prepare_reviewed_run(&f, "plan_o", "成员版\r\n").await;
        let Landing::Done(record) = publish::land(&f.state, &integration, &run, None, async { None }, || false).await else {
            panic!("{who}")
        };
        let original = run["originalSha"].as_str().unwrap().to_string();
        git(&f.mirror, &["reset", "-q", "--hard", &original]).await;
        let mut half = run.clone();
        (half["settled"], half["writeBack"]) = (json!(false), record);
        let rid = run_id.clone();
        f.state.db.call(move |conn| runs::save_run(conn, &rid, &half)).await.unwrap();
        test_hooks::set_readers_wait(&id, Duration::from_millis(50));
        let reading = read_as(&f, who).await;
        recovery_ops::reconcile(&f.state).await;
        let after = f.run(&run_id).await.unwrap();
        eprintln!("Q6 | start | {who} | phase {} settled {}", after["phase"], after["settled"]);
        assert_eq!((&after["phase"], &after["settled"]), (&json!("REVIEWED"), &json!(false)));
        assert_eq!(f.head().await, original);
        drop(reading);
        recovery_ops::reconcile(&f.state).await;
        let after = f.run(&run_id).await.unwrap();
        assert_eq!((&after["phase"], &after["settled"]), (&json!("PUBLISHED"), &json!(true)));
        assert_eq!(fs::read_to_string(f.user.join("说明.txt")).unwrap(), "成员版\r\n");
        test_hooks::clear_readers_wait(&id);
        let _ = integration.close(false).await;
        f.end().await;
    }))
    .await;
}

/// 第 7 问：第二把锁拿不到时第一把马上放掉，项目锁也放掉；别的读方当场进得来。
#[tokio::test(flavor = "multi_thread")]
async fn acclkr1s_q7_a_writer_that_gives_up_keeps_no_lock() {
    let f = Fixture::new("acclkr1s-q7").await;
    let id = project_id_of(&f.mirror);
    test_hooks::set_readers_wait(&id, Duration::from_secs(600));
    let cli = lock::cli_shared(&f.data, &id).unwrap();
    assert_eq!(try_no_readers_now(&f.data, &id).unwrap().unwrap_err(), ReadersBusy::DirectCli);
    assert!(lock::no_readers(&f.data, &id).unwrap().is_some(), "the first lock is free again");
    let waiting = test_hooks::on_wait(&id);
    let (st, folder) = (f.state.clone(), f.user.to_string_lossy().into_owned());
    let asked = stopping::Asked::now(&f.state, &f.session);
    let writer = tokio::spawn(stopping::on_behalf(asked, async move { hold(&st, &folder).await.map(|_| ()) }));
    waiting.await.unwrap();
    drop(read_as(&f, "正在建立或读取代码索引").await);
    // It gives up when its user says stop, not when a clock runs out.
    f.state.orchestrator.registry().stops.stop(&f.session);
    assert_eq!(writer.await.unwrap().unwrap_err(), stopping::NOT_STARTED);
    assert!(lock::project(&f.data, &id).unwrap().is_some() && turn(&f.mirror).try_lock_owned().is_ok());
    assert!(lock::no_readers(&f.data, &id).unwrap().is_some() && !holds_no_readers(&f.data, &id));
    drop(cli);
    test_hooks::clear_readers_wait(&id);
    f.end().await;
}

/// 第 8 问：没有读方时三条正路写了什么、发了什么、说了什么、起了哪些 git。只用两棵树都有的东西，所以同一段也能放到
/// 基底上跑；两份 `Q8|` 行逐行比。
mod parity {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::{Map, Value, json};

    use crate::local::publish::{self, Landing};
    use crate::orchestrator::dispatch::{DispatchOptions, dispatch};
    use crate::orchestrator::git_run::{Base, RunIntegration};
    use crate::orchestrator::local_run_tests::{Fixture, git, task};
    use crate::orchestrator::{recovery_ops, routing, runs, shown};
    use crate::{repo, worktree};

    async fn reviewed(f: &Fixture, id: &str, text: &str) -> (Value, RunIntegration) {
        let mut run = f.run(id).await.unwrap();
        let at = PathBuf::from(run["candidatePath"].as_str().unwrap());
        fs::write(at.join("说明.txt"), text).unwrap();
        git(&at, &["add", "--all"]).await;
        git(&at, &["commit", "-q", "-m", "member"]).await;
        let sha = git(&at, &["rev-parse", "HEAD"]).await;
        let (live, _) = f.state.orchestrator.registry().run(id).unwrap();
        let prev = live.lock().await.integration.clone().unwrap();
        f.state.orchestrator.registry().remove(id);
        let base = Base {
            workspace: prev.workspace.to_string_lossy().into_owned(),
            repository: prev.repository.clone(),
            original_branch: prev.original_branch.clone(),
            original_sha: prev.original_head.clone(),
        };
        let made = RunIntegration::reconnect(&base, &at, &prev.candidate_branch, &sha).await.unwrap();
        let folder = f.user.to_string_lossy().into_owned();
        let (before, thread, task) = (run["originalSha"].clone(), run["threadIds"][0].clone(), run["tasks"][0]["id"].clone());
        for (key, value) in [
            ("phase", json!("REVIEWED")),
            ("settled", json!(true)),
            ("candidateSha", json!(sha)),
            ("publishIntent", json!(sha)),
            ("qualityRequired", json!(false)),
            ("review", json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["ok"]})),
            (
                "attempts",
                json!([{"taskId": task, "threadId": thread, "agentId": "codex", "exitedAt": 5, "exitCode": 0, "receipt": "PASSED",
                "input": before, "before": before, "after": sha}]),
            ),
        ] {
            run[key] = value;
        }
        run["policy"]["approvedVerificationChecksByWorkspace"] = json!({ folder: ["test"] });
        let (rid, policy, tid) = (id.to_string(), run["policy"].to_string(), thread.as_str().unwrap().to_string());
        let saved = f.state.db.call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 1)",
                rusqlite::params![routing::POLICY_KEY, policy],
            )?;
            runs::update_thread(conn, &tid, &json!({"status": "DONE", "progress": 100, "receipt": {"status": "PASSED"}}))?;
            runs::save_run(conn, &rid, &run)
        });
        (saved.await.unwrap(), made)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn acclkr1s_q8_what_the_three_ways_leave_without_a_reader() {
        for way in ["approve", "mention", "undo"] {
            let f = Fixture::new("acclkr1s-q8").await;
            let mut events = f.state.hub.tap_for_test();
            let started = Arc::new(Mutex::new(Vec::new()));
            let (seen, under) = (started.clone(), f.data.to_path_buf());
            let watch = worktree::started::before_each(move |cwd, args| {
                if cwd.starts_with(&under) {
                    seen.lock().unwrap().push(args.iter().find(|a| !a.starts_with('-')).unwrap_or(&"").to_string());
                }
            });
            let count = |step: &str| {
                let list = std::mem::take(&mut *started.lock().unwrap());
                println!("Q8|{way}|{step}|git {}|{}", list.len(), list.join(" "));
            };
            fs::write(f.user.join("说明.txt"), "用户改\r\n").unwrap();
            let id = if way == "mention" {
                let locked = Map::from_iter([("t1".to_string(), json!("codex"))]);
                let opts = DispatchOptions {
                    run_id: "run_m".into(),
                    locked,
                    way: Some(crate::org::effective::Way::Mention),
                    ..Default::default()
                };
                dispatch(&f.state, &f.session, &[task()], "改说明", opts).await.unwrap();
                "run_m"
            } else {
                f.card("plan_p", json!({})).await;
                f.approve("plan_p").await.unwrap();
                "run_plan_p"
            };
            count("start");
            assert_eq!(fs::read_to_string(f.mirror.join("说明.txt")).unwrap(), "用户改\r\n", "synced");
            let (run, integration) = reviewed(&f, id, "成员版\r\n").await;
            count("(by the test)");
            if way == "approve" {
                let Landing::Done(record) = publish::land(&f.state, &integration, &run, None, async { None }, || false).await else {
                    panic!()
                };
                println!("Q8|{way}|land|{}", record["message"]);
            } else {
                let of = run.clone();
                let shown = f.state.db.call(move |conn| shown::write_back(conn, &of)).await.unwrap();
                let ask = json!({"action": "publish", "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": "k", "shown": shown});
                let answer = recovery_ops::confirm(&f.state, &f.session, id, &ask).await.map_err(|e| e.message);
                println!("Q8|{way}|write back|{answer:?}");
            }
            count("land");
            if way == "undo" {
                let run = f.run(id).await.unwrap();
                let ask = json!({"revision": run["revision"], "writeBackId": run["writeBack"]["id"]});
                println!("Q8|{way}|undo|{:?}", recovery_ops::undo_write_back(&f.state, &f.session, id, &ask).await);
                count("undo");
            }
            drop(watch);
            println!("Q8|{way}|folder|{:?}", fs::read_to_string(f.user.join("说明.txt")).unwrap());
            println!("Q8|{way}|copy|{:?}", fs::read_to_string(f.mirror.join("说明.txt")).unwrap());
            while let Ok(event) = events.try_recv() {
                let more =
                    [&event["message"]["type"], &event["message"]["content"], &event["session"]["planStatus"], &event["thread"]["status"]];
                println!("Q8|{way}|event|{}|{}", event["type"], more.map(Value::to_string).join("|"));
            }
            let (sid, run) = (f.session.clone(), f.run(id).await.unwrap());
            for m in f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap() {
                println!("Q8|{way}|stored|{}|{}", m["type"], m["content"]);
            }
            let keys: Vec<&String> = run.as_object().unwrap().keys().collect();
            println!("Q8|{way}|run|{} {} {}|{keys:?}", run["phase"], run["settled"], run["writeBack"]["state"]);
            let _ = integration.close(false).await;
            f.end().await;
        }
    }
}
