//! No member of the run was started: then the approval is not used up, whichever step it was that failed. With real
//! approvals and stand-in tools that write down when they are started.

use std::sync::atomic::AtomicUsize;

use super::*;
use crate::process::Spec;
use crate::process::pretend::{End, in_dir, pretend};

#[path = "verdict_tests.rs"]
mod verdict;

async fn plan(w: &World, round: usize) -> Value {
    let id = format!("m{round}");
    w.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap()["planPayload"].clone()
}

/// What the recovery list shows of the run of this round.
async fn listed(w: &World, round: usize) -> Option<Value> {
    let sid = w.f.session_id.clone();
    let stored = w.state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_managed_runs(conn, Some(&sid))?)));
    let (session, runs) = stored.await.unwrap();
    let all = recovery::previews(&w.state, &session, &runs).await.map_err(|e| e.message).unwrap();
    all.into_iter().find(|p| p["runId"] == format!("run_p{round}"))
}

/// So many clicks at once, all of them on the card as it is shown now.
async fn clicks(w: &mut World, round: usize, n: usize) -> Vec<Result<(), String>> {
    let (sid, plan, mid) = (w.f.session_id.clone(), format!("p{round}"), format!("m{round}"));
    let mut request = json!({"planId": plan, "messageId": mid, "revisionCount": 0});
    let card = shown::plan_card(&w.state, &sid, &plan, Some(&mid), &request).await.unwrap();
    for (task, list) in card["routes"].as_object().unwrap() {
        w.agreed.insert(task.clone(), list.as_array().unwrap().clone());
    }
    request["shown"] = card["digest"].clone();
    let click = || {
        let (state, sid, request) = (w.state.clone(), sid.clone(), request.clone());
        tokio::spawn(async move { approve::approve(&state, &sid, &request).await.map_err(|refused| refused.message) })
    };
    let clicked: Vec<_> = (0..n).map(|_| click()).collect();
    let mut told = vec![];
    for one in clicked {
        told.push(one.await.unwrap());
    }
    told
}

async fn click(w: &mut World, round: usize) -> Result<(), String> {
    clicks(w, round, 1).await.remove(0)
}

/// Nobody was started, the card waits again and says why, and there is nothing of it anywhere else.
pub(super) async fn waits_again(w: &mut World, round: usize, scene: &str) {
    let card = plan(w, round).await;
    assert_eq!((&card["status"], w.judge()), (&json!("PENDING"), 0), "{scene}: {card}");
    assert!(card["notBegun"]["why"].as_str().is_some_and(|why| !why.is_empty()), "{scene}: {card}");
    nothing_is_left(w, round, "AWAITING_PLAN_APPROVAL", scene).await;
}

/// Nobody works (`status` is that of the session), nothing of a run is anywhere, and none starts by itself.
async fn nothing_is_left(w: &mut World, round: usize, status: &str, scene: &str) {
    assert_eq!(listed(w, round).await, None, "{scene}");
    assert!(w.registry().run(&format!("run_p{round}")).is_none(), "{scene}");
    assert_eq!(session_status(w).await, status, "{scene}: nobody works");
    // Nothing looks at it again by itself.
    super::super::dispatch::schedule(&w.state);
    w.settled().await;
    assert_eq!(w.judge(), 0, "{scene}: started without a click");
}

async fn session_status(w: &World) -> String {
    let sid = w.f.session_id.clone();
    let session = w.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    session["planStatus"].as_str().unwrap().to_string()
}

/// Several clicks at once start it, one time.
pub(super) async fn starts_once(w: &mut World, round: usize, scene: &str) {
    let first = w.f.stub_calls().len();
    let told = clicks(w, round, 3).await;
    assert!(told.iter().all(Result::is_ok), "{scene}: {told:?}");
    w.started().await;
    let (card, run) = (plan(w, round).await, w.run(round).await);
    assert_eq!((&card["status"], &card["notBegun"]), (&json!("APPROVED"), &Value::Null), "{scene}");
    assert_eq!(run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == format!("a{round}")).count(), 1, "{scene}: {run}");
    w.over().await;
    w.judge();
    let of_first = format!("[执行单] a{round} ");
    let starts = w.f.stub_calls()[first..].iter().filter(|c| c["event"] == "argv" && c.to_string().contains(&of_first)).count();
    assert_eq!(starts, 1, "{scene}");
}

async fn world() -> World {
    one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": true})).await
}

// The rule itself: whatever command of Git fails between the click and the first member, either somebody is started
// or the card waits again; and then one more yes starts it. Every round is that of a kernel that was just started, so
// the first command is always the question which Git this is, whatever the tests beside this one asked before.
#[tokio::test(flavor = "multi_thread")]
async fn whichever_command_of_git_fails_a_yes_is_used_up_only_by_a_start() {
    let mut w = world().await;
    let (mut back, mut reasons) = (0, std::collections::BTreeSet::new());
    for n in 1.. {
        w.card(n).await;
        w.script(n, 0, "PASS");
        let before = session_status(&w).await;
        crate::git_version::pretend::just_started(&w.state.data_dir);
        let (here, asked) = (in_dir(&w.f.root, &[]), AtomicUsize::new(0));
        let (version, first) = (in_dir(&w.state.data_dir, &["--version"]), Arc::new(AtomicUsize::new(0)));
        let seen = first.clone();
        let failing = pretend(End::TimedOut, move |spec: &Spec| {
            here(spec) && {
                let now = asked.fetch_add(1, Ordering::SeqCst) + 1;
                if now == 1 && version(spec) {
                    seen.fetch_add(1, Ordering::SeqCst);
                }
                now == n
            }
        });
        let told = click(&mut w, n).await;
        let hit = failing.hits() > 0;
        drop(failing);
        let scene = format!("command {n}: {told:?}");
        assert_eq!(first.load(Ordering::SeqCst), 1, "{scene}: the version was not asked first");
        assert!(n > 1 || told.is_err(), "{scene}: went on without knowing which Git this is");
        match told {
            Ok(()) => {
                w.started().await;
                assert_eq!(plan(&w, n).await["status"], "APPROVED", "{scene}");
                w.over().await;
                w.judge();
            }
            Err(told) => {
                assert!(hit, "{scene}");
                if n == 1 {
                    assert!(told.starts_with("没有问到这台电脑上 Git 的版本（8 秒内没有回答）") && told.contains("请稍后再试"), "{scene}");
                    assert!(w.run(n).await.is_null(), "{scene}: a run was stored before the version was known");
                } else {
                    assert!(told.contains("没有开始") || told.contains("没有派工") || told.contains("请重试"), "{scene}");
                }
                if w.run(n).await.is_null() {
                    let card = plan(&w, n).await;
                    assert_eq!((&card["status"], &card["notBegun"], w.judge()), (&json!("PENDING"), &Value::Null, 0), "{scene}");
                    nothing_is_left(&mut w, n, &before, &scene).await;
                } else {
                    waits_again(&mut w, n, &scene).await;
                    back += 1;
                    reasons.insert(plan(&w, n).await["notBegun"]["why"].to_string());
                }
                starts_once(&mut w, n, &scene).await;
            }
        }
        if !hit {
            break;
        }
    }
    println!("{back} came back: {reasons:#?}");
    // The making of the candidate and of the member's own work tree are among them.
    assert!(back >= 4 && reasons.len() >= 2, "{back}: {reasons:?}");
    w.f.shutdown_current().await;
}

/// One way to fail between the approval and the first member.
struct Scene {
    name: &'static str,
    breaks: &'static str,
    mends: &'static str,
    why: &'static str,
}

const RUNNING: &str = "NEW.key LIKE 'orchestration_run:%' AND json_extract(NEW.value_json, '$.phase') = 'RUNNING'";

// Those that were found one by one, and others beside them: the row of the task is gone when the member comes to it,
// the rows cannot be stored, the start cannot be, the tool cannot be started.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_was_not_started_leaves_the_card_to_be_approved_again() {
    let scenes = [
        Scene {
            name: "row gone",
            breaks: "CREATE TRIGGER gone_i AFTER INSERT ON app_settings WHEN {RUNNING} BEGIN DELETE FROM thread_nodes; END;
                     CREATE TRIGGER gone_u AFTER UPDATE ON app_settings WHEN {RUNNING} BEGIN DELETE FROM thread_nodes; END;",
            mends: "DROP TRIGGER gone_i; DROP TRIGGER gone_u;",
            why: "没能读出要做的任务，成员没有启动",
        },
        Scene {
            name: "rows not stored",
            breaks: "CREATE TRIGGER no_row BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'storage failed'); END;",
            mends: "DROP TRIGGER no_row;",
            why: "保存任务时出错",
        },
        Scene {
            name: "start not stored",
            breaks: "CREATE TRIGGER no_start_i BEFORE INSERT ON app_settings WHEN {RUNNING} AND json_array_length(NEW.value_json, '$.attempts') > 0
                       BEGIN SELECT RAISE(ABORT, 'storage failed'); END;
                     CREATE TRIGGER no_start_u BEFORE UPDATE ON app_settings WHEN {RUNNING} AND json_array_length(NEW.value_json, '$.attempts') > 0
                       BEGIN SELECT RAISE(ABORT, 'storage failed'); END;",
            mends: "DROP TRIGGER no_start_i; DROP TRIGGER no_start_u;",
            why: "没能记下这一轮已经开始（保存时出错），成员没有启动",
        },
    ];
    let mut w = world().await;
    for (i, scene) in scenes.iter().enumerate() {
        let round = i + 1;
        w.card(round).await;
        w.script(round, 0, "PASS");
        w.sql(scene.breaks.replace("{RUNNING}", RUNNING)).await;
        let told = click(&mut w, round).await.unwrap_err();
        assert!(told.contains("这次批准没有用掉，方案回到了待批准"), "{}: {told}", scene.name);
        assert!(!told.contains("内部错误"), "{}: nobody can use that: {told}", scene.name);
        w.sql(scene.mends.into()).await;
        waits_again(&mut w, round, scene.name).await;
        let why = plan(&w, round).await["notBegun"]["why"].as_str().unwrap().to_string();
        assert!(why.contains(scene.why) && told.starts_with(&why), "{}: {why} / {told}", scene.name);
        starts_once(&mut w, round, scene.name).await;
    }
    w.f.shutdown_current().await;
}

// The system refuses to start the tool. That is known only after the click was answered, so it is said once more.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_that_cannot_be_started_is_no_start() {
    let mut w = world().await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    for cli in w.state.cli_store.write().unwrap().iter_mut() {
        cli["executablePath"] = json!(w.f.root.join("nowhere.exe").to_string_lossy());
    }
    let mut events = w.state.hub.tap_for_test();
    let _ = click(&mut w, 1).await;
    let began = Instant::now();
    while plan(&w, 1).await["status"] != "PENDING" {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let mut told = None;
    while told.is_none() {
        assert!(began.elapsed() < LIMIT, "nobody is told");
        match events.try_recv() {
            Ok(event) if event["type"] == "ERROR" => told = event["message"].as_str().map(str::to_string),
            Ok(_) => {}
            Err(_) => tokio::time::sleep(Duration::from_millis(30)).await,
        }
    }
    assert!(told.as_ref().unwrap().contains("批准没有用掉"), "{told:?}");
    // Why the first task was not started, not that the second waited for it.
    let why = plan(&w, 1).await["notBegun"]["why"].as_str().unwrap().to_string();
    assert!(why.contains("CODEX 启动不起来（") && !why.contains("前置任务"), "{why}");
    w.show_up();
    waits_again(&mut w, 1, "no tool").await;
    starts_once(&mut w, 1, "no tool").await;
    w.f.shutdown_current().await;
}

// The key of a service is gone when its member comes to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_without_its_key_is_the_reason_on_the_card() {
    let mut w = one(&[], json!({"workerCliOnly": false, "enabled": false})).await;
    (w.talk, w.away) = (true, MEMBERS.to_vec());
    w.show_up();
    w.card(1).await;
    w.script(1, 0, "PASS");
    for change in ["INSERT", "UPDATE"] {
        w.sql(format!(
            "CREATE TRIGGER no_key_{change} AFTER {change} ON app_settings WHEN {RUNNING} AND json_array_length(NEW.value_json, '$.attempts') > 0
               BEGIN UPDATE providers SET api_key = ''; END;"
        ))
        .await;
    }
    let _ = click(&mut w, 1).await;
    let began = Instant::now();
    while plan(&w, 1).await["status"] != "PENDING" {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let why = plan(&w, 1).await["notBegun"]["why"].as_str().unwrap().to_string();
    assert!(why.contains("缺少有效的 API Key 或服务商配置") && !why.contains("前置任务"), "{why}");
    assert_eq!(w.judge(), 0);
    w.f.shutdown_current().await;
}

// The other side of the line: one member has worked, so the yes is used up. What is left is interrupted, and goes on
// from the recovery list by a click, without doing the first task again.
#[tokio::test(flavor = "multi_thread")]
async fn after_the_first_member_what_is_left_goes_on_from_the_recovery_list() {
    let mut w = world().await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    w.sql(
        "CREATE TABLE was AS SELECT value_json FROM app_settings WHERE key = 'model_routing_policy';
         CREATE TRIGGER broken_i AFTER UPDATE ON thread_nodes WHEN NEW.status = 'DONE'
           BEGIN UPDATE app_settings SET value_json = x'00' WHERE key = 'model_routing_policy'; END;
         CREATE TRIGGER broken_u AFTER INSERT ON thread_nodes WHEN 0 BEGIN SELECT 1; END;"
            .into(),
    )
    .await;
    click(&mut w, 1).await.unwrap();
    let began = Instant::now();
    // Given back too, not only stored as ended: until then the recovery list does not show it.
    let at_work = |w: &World| w.registry().run("run_p1").is_some_and(|(_, c)| !c.feedback.load(Ordering::SeqCst));
    while w.run(1).await["phase"] != "INTERRUPTED" || at_work(&w) {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(w.judge(), 1);
    let (card, run) = (plan(&w, 1).await, w.run(1).await);
    assert_eq!((&card["status"], &card["notBegun"], &run["notBegun"]), (&json!("APPROVED"), &Value::Null, &Value::Null), "{run}");
    assert!(run["cardBefore"].is_null(), "{run}");
    let told = run["summary"].as_str().unwrap();
    assert!(told.contains("有 1 项没有派工") && !told.contains("这一轮还没有开始"), "{told}");
    assert_eq!(w.thread(1, "b1").await["latestLine"], super::super::dispatch::UNREAD);
    w.readable().await;
    // The card gives no second start, and the list has the rest.
    let (sid, again) = (w.f.session_id.clone(), json!({"planId": "p1", "messageId": "m1", "revisionCount": 0}));
    approve::approve(&w.state, &sid, &again).await.map_err(|e| e.message).unwrap();
    assert_eq!((plan(&w, 1).await["status"].clone(), w.judge()), (json!("APPROVED"), 0));
    assert!(listed(&w, 1).await.unwrap()["actions"].as_array().unwrap().contains(&json!("resume")));
    w.go_on().await;
    w.over().await;
    w.judge();
    let run = w.run(1).await;
    let of = |task: &str| run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task).count();
    assert_eq!((of("a1"), of("b1")), (1, 1), "{run}");
    w.f.shutdown_current().await;
}

// The first task comes to nothing and the second, which does not need it, is started: that is a start, and what is told
// at the end is not that nothing began.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_after_one_that_came_to_nothing_uses_the_yes_up() {
    let mut w = world().await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    let gone = "BEGIN DELETE FROM thread_nodes WHERE id = json_extract(NEW.value_json, '$.taskThreads.a1'); END;";
    w.sql(format!(
        "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.proposedTasks[1].dependsOn', json('[]')) WHERE id = 'm1';
         CREATE TRIGGER gone_i AFTER INSERT ON app_settings WHEN {RUNNING} {gone}
         CREATE TRIGGER gone_u AFTER UPDATE ON app_settings WHEN {RUNNING} {gone}"
    ))
    .await;
    click(&mut w, 1).await.unwrap();
    let began = Instant::now();
    while !w.run(1).await["phase"].as_str().is_some_and(|phase| ["BLOCKED", "INTERRUPTED"].contains(&phase)) {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(w.judge(), 1);
    let (card, run) = (plan(&w, 1).await, w.run(1).await);
    assert_eq!((&card["status"], &card["notBegun"], &run["notBegun"]), (&json!("APPROVED"), &Value::Null, &Value::Null), "{run}");
    let of = |task: &str| run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task).count();
    assert_eq!((of("a1"), of("b1")), (0, 1), "{run}");
    let told = run["summary"].as_str().unwrap();
    assert!(told.contains("本轮存在未完成或未交付任务") && !told.contains("还没有开始"), "{told}");
    w.f.shutdown_current().await;
}

// Not even that nothing began can be stored. What is told is so, nothing starts, and there are three ways out: the next
// start of the program, the same click again, and "go on", which gives the card back when it cannot go on either.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_cannot_be_put_back_at_once_is_later() {
    for way in ["restart", "click", "go on"] {
        let mut w = world().await;
        w.card(1).await;
        w.script(1, 0, "PASS");
        w.sql(
            "CREATE TRIGGER no_row BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'storage failed'); END;
             CREATE TRIGGER no_card BEFORE UPDATE ON messages WHEN json_extract(NEW.plan_payload_json, '$.status') = 'PENDING'
               BEGIN SELECT RAISE(ABORT, 'storage failed'); END;"
                .into(),
        )
        .await;
        let told = click(&mut w, 1).await.unwrap_err();
        assert!(told.contains("没有开始，但没能把方案放回待批准，重新打开程序后会放回"), "{told}");
        assert_eq!((plan(&w, 1).await["status"].clone(), w.judge()), (json!("APPROVED"), 0));
        if way == "go on" {
            w.sql("DROP TRIGGER no_card;".into()).await;
            let preview = w.preview(&w.run(1).await).await;
            let request = json!({"action": "resume", "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": "k", "shown": preview["shown"]});
            let told = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &request).await.unwrap_err().message;
            assert!(told.contains("方案回到了待批准"), "{told}");
            w.sql("DROP TRIGGER no_row;".into()).await;
        } else {
            w.sql("DROP TRIGGER no_row; DROP TRIGGER no_card;".into()).await;
        }
        if way == "restart" {
            w.restart().await;
        } else if way == "click" {
            let (sid, again) = (w.f.session_id.clone(), json!({"planId": "p1", "messageId": "m1", "revisionCount": 0}));
            let told = approve::approve(&w.state, &sid, &again).await.unwrap_err().message;
            assert!(told.contains("方案回到了待批准"), "{told}");
        }
        waits_again(&mut w, 1, way).await;
        starts_once(&mut w, 1, way).await;
        w.f.shutdown_current().await;
    }
}
