//! Positions at a real approval and at the work after it: whom they refuse a task is not started, whoever would step in
//! is not either, and the yes is not used up by that. With stand-in tools that write down when they are started.

use super::begun::{starts_once, waits_again};
use super::*;
use crate::org;

impl World {
    /// Stores an organization with a position for each of `members`, which allows everything but what its `change` says.
    async fn organize(&self, enforced: bool, members: &[(&str, Value)]) {
        let position = |i: usize, change: &Value| {
            let mut grants = json!({"canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
                "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
                "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null});
            grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            json!({"id": format!("pos_{i:016}"), "name": (["员工", "顾问", "旁听"][i]), "rank": 5, "badge": "teal", "grants": grants,
                "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": i})
        };
        let positions: Vec<Value> = members.iter().enumerate().map(|(i, (_, change))| position(i, change)).collect();
        let seat = |(i, (id, _)): (usize, &(&str, Value))| json!({"agentId": id, "positionId": format!("pos_{i:016}"), "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}});
        let members: Vec<Value> = members.iter().enumerate().map(seat).collect();
        let draft: org::model::Draft = serde_json::from_value(json!({"enforced": enforced,
            "rules": {"subtreeDispatch": false, "reviewerOutranks": false}, "positions": positions, "departments": [], "members": members}))
        .unwrap();
        let save = move |conn: &mut rusqlite::Connection| {
            let revision = org::store::load(conn)?.revision;
            assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
            Ok(())
        };
        self.state.db.call(save).await.unwrap();
    }

    async fn enforce(&self, on: bool) {
        self.sql(format!("UPDATE org_settings SET enforced = {on} WHERE id = 1;")).await;
    }

    /// The card of `round` with `chosen` on it, and the request that says yes to it.
    async fn shown_with(&mut self, round: usize, chosen: Value) -> (Value, Value) {
        let (sid, plan, mid) = (self.f.session_id.clone(), format!("p{round}"), format!("m{round}"));
        let mut request = json!({"planId": plan, "messageId": mid, "revisionCount": 0});
        request.as_object_mut().unwrap().extend(chosen.as_object().unwrap().clone());
        let card = shown::plan_card(&self.state, &sid, &plan, Some(&mid), &request).await.unwrap();
        for (task, list) in card["routes"].as_object().unwrap() {
            self.agreed.insert(task.clone(), list.as_array().unwrap().clone());
        }
        request["shown"] = card["digest"].clone();
        (card, request)
    }

    async fn press(&self, request: &Value) -> Result<(), approve::Refusal> {
        approve::approve(&self.state, &self.f.session_id, request).await
    }

    /// Both tasks of `round` given to `members` by the user. The plan names codex: given to it, a task is not named.
    async fn given_to(&self, round: usize, members: [&str; 2]) -> Value {
        let mut edited = self.tasks(round).await;
        for (task, member) in edited.iter_mut().zip(members) {
            task["agentId"] = json!(member);
        }
        json!({"editedTasks": edited})
    }

    async fn status(&self, round: usize) -> Value {
        let id = format!("m{round}");
        self.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap()["planPayload"]["status"].clone()
    }

    /// Waits until the card is back, and where the project is stands on it too: that comes last.
    async fn comes_back(&mut self, round: usize) {
        let began = Instant::now();
        loop {
            let id = format!("m{round}");
            let card = self.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap();
            assert_eq!(self.judge(), 0, "somebody was started");
            if card["planPayload"]["status"] == "PENDING" && card["planPayload"]["notBegun"]["commit"].is_string() {
                return;
            }
            assert!(began.elapsed() < LIMIT, "{card}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Given back too, not only stored as ended: until then the recovery list does not show it, and refuses a click.
    async fn ends(&self, round: usize) -> Value {
        let began = Instant::now();
        loop {
            let run = self.run(round).await;
            let over = self.registry().run(&format!("run_p{round}")).is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst));
            if over && ["INTERRUPTED", "BLOCKED"].contains(&run["phase"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(began.elapsed() < LIMIT, "does not end: {run}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

/// Codex and opencode, of whom codex comes first, and the supervisor.
async fn two() -> World {
    let mut w = one(&[("codex", Some("gpt-5-mini")), ("opencode", Some("plain-one"))], json!({"enabled": true})).await;
    w.away = vec!["codebuddy", "gemini"];
    w.show_up();
    w
}

const NAMED_ONLY: &str = "只接指名派给他的任务，不参加自动派工";

// The user gives tasks to members who may not take them: refused, all of it at once, and nothing of the card is used up.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_to_what_positions_refuse_is_none_and_names_every_task() {
    let mut w = two().await;
    w.organize(true, &[("opencode", json!({"canWrite": false})), ("claude", json!({"writeScope": ["docs/"]}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    let choice = w.given_to(1, ["opencode", "claude"]).await;
    let (card, request) = w.shown_with(1, choice.clone()).await;
    // The card says it before the click.
    let refused = card["limits"]["refused"].as_array().unwrap();
    assert_eq!(
        refused.iter().map(|r| (&r["taskId"], &r["rule"])).collect::<Vec<_>>(),
        [(&json!("a1"), &json!("P3")), (&json!("b1"), &json!("P10"))]
    );
    assert_eq!(card["routes"], json!({"a1": [], "b1": []}));
    let no = w.press(&request).await.unwrap_err();
    assert_eq!(no.code, Some("ORG_ASSIGNMENT_REFUSED"), "{}", no.message);
    assert!(no.message.contains("“a1”：“OPENCODE”的职位“员工”") && no.message.contains("“b1”：“CLAUDE”的职位“顾问”"), "{}", no.message);
    assert!(no.message.contains("设置 → 团队 → 组织架构"), "{}", no.message);
    assert_eq!((w.status(1).await, w.run(1).await, w.judge()), (json!("PENDING"), Value::Null, 0));
    // Allowed since: the yes was to a card that said something else.
    w.organize(true, &[("opencode", json!({})), ("claude", json!({}))]).await;
    let old = w.press(&request).await.unwrap_err();
    assert_eq!((old.code, old.message.contains("（职位限制、谁来做、用什么模型和后备）")), (Some(shown::CHANGED), true), "{}", old.message);
    assert_eq!((w.status(1).await, w.run(1).await), (json!("PENDING"), Value::Null));
    let (_, request) = w.shown_with(1, choice).await;
    w.press(&request).await.unwrap();
    w.started().await;
    w.over().await;
    w.f.shutdown_current().await;
}

// A position that changes who may do nothing of this plan was not what the user saw either.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_is_for_the_positions_of_that_moment() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    let (was, request) = w.shown_with(1, json!({})).await;
    w.organize(true, &[("codex", json!({"mentionable": false}))]).await;
    let (is, _) = w.shown_with(1, json!({})).await;
    assert_eq!(was["routes"], is["routes"]);
    let no = w.press(&request).await.unwrap_err();
    assert_eq!((no.code, no.message.contains("（职位限制）")), (Some(shown::CHANGED), true), "{}", no.message);
    assert_eq!((w.status(1).await, w.run(1).await), (json!("PENDING"), Value::Null));
    w.f.shutdown_current().await;
}

// The place that counts is the transaction which takes the yes: whatever was looked at before it.
#[tokio::test(flavor = "multi_thread")]
async fn what_positions_refuse_is_refused_where_the_yes_is_taken() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    let choice = w.given_to(1, ["opencode", "claude"]).await;
    let take = async |w: &World, digest: &Value| {
        let sid = w.f.session_id.clone();
        let card = w.state.db.call(move |conn| store::plan_card(conn, &sid, "p1", Some("m1"))).await.unwrap();
        let made = approve::choice(&w.state, &w.f.session_id, &card["planPayload"], &choice, false).await.unwrap();
        let mut next = card["planPayload"].clone();
        (next["status"], next["runId"]) = (json!("APPROVED"), json!("run_p1"));
        let sent = digest.as_str().map(str::to_string);
        let yes = shown::Yes { sent, picked: shown::picked(&choice), disk: None, tasks: Some(made.chosen()) };
        approve::record_approval(&w.state, &w.f.session_id, &card, next, Default::default(), yes).await
    };
    let (was, _) = w.shown_with(1, choice.clone()).await;
    w.organize(true, &[("opencode", json!({"canWrite": false}))]).await;
    let no = take(&w, &was["digest"]).await.unwrap_err();
    assert_eq!((no.code, no.message.contains("职位限制")), (Some(shown::CHANGED), true), "{}", no.message);
    // And with the card as it is now.
    let (is, _) = w.shown_with(1, choice.clone()).await;
    let no = take(&w, &is["digest"]).await.unwrap_err();
    assert_eq!(no.code, Some("ORG_ASSIGNMENT_REFUSED"), "{}", no.message);
    assert_eq!((w.status(1).await, w.run(1).await), (json!("PENDING"), Value::Null));
    w.f.shutdown_current().await;
}

// Everybody else is kept from the task: the supervisor does not do it instead, and the user is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_nobody_may_do_is_not_approved_for_the_supervisor() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({"autoDispatch": false})), ("opencode", json!({"autoDispatch": false}))]).await;
    w.card(1).await;
    let (card, request) = w.shown_with(1, json!({})).await;
    assert_eq!((&card["routes"], card["limits"]["nobody"].as_array().unwrap().len()), (&json!({"a1": [], "b1": []}), 2), "{card}");
    let no = w.press(&request).await.unwrap_err();
    assert_eq!(no.code, Some("ORG_NO_WORKERS"), "{}", no.message);
    assert!(no.message.contains(NAMED_ONLY) && no.message.contains("主控不会自己顶上"), "{}", no.message);
    assert_eq!((w.status(1).await, w.run(1).await, w.judge()), (json!("PENDING"), Value::Null, 0));
    w.f.shutdown_current().await;
}

/// Approved while the members are busy elsewhere; then the positions become `members`, and the members are free.
async fn changed_before_the_start(w: &mut World, chosen: Value, members: &[(&str, Value)]) -> Result<(), String> {
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    let (_, request) = w.shown_with(1, chosen).await;
    let told = w.press(&request).await.map_err(|e| e.message);
    w.settled().await;
    w.organize(true, members).await;
    drop(busy);
    super::super::dispatch::schedule(&w.state);
    told
}

// Between the yes and the first member the positions close: nobody is started, the supervisor neither, and the card
// waits again with the reason. Opened again, one yes starts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_is_not_used_up_when_positions_close_before_the_first_start() {
    let shut = [("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false}))];
    for named in [false, true] {
        let mut w = two().await;
        w.organize(true, &[("codex", json!({}))]).await;
        w.card(1).await;
        w.script(1, 0, "PASS");
        let chosen = if named { w.given_to(1, ["opencode", "claude"]).await } else { json!({}) };
        changed_before_the_start(&mut w, chosen, &shut).await.unwrap();
        w.comes_back(1).await;
        waits_again(&mut w, 1, "closed").await;
        let id = "m1".to_string();
        let card = w.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap();
        let why = card["planPayload"]["notBegun"]["why"].as_str().unwrap();
        let who = if named { "“OPENCODE”的职位“顾问”" } else { "“CODEX”的职位“员工”" };
        assert!(why.starts_with(&format!("没有开始：按组织架构不能派工。{who}不允许接要改文件的任务")), "{why}");
        w.organize(true, &[("codex", json!({}))]).await;
        starts_once(&mut w, 1, "opened").await;
        w.f.shutdown_current().await;
    }
}

// Only the first of the list may not any more: the next one of it does the task.
#[tokio::test(flavor = "multi_thread")]
async fn the_next_of_the_list_takes_the_task_of_one_who_may_not() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    changed_before_the_start(&mut w, json!({}), &[("codex", json!({"autoDispatch": false}))]).await.unwrap();
    assert_eq!(w.agreed["a1"][0]["agentId"], "codex");
    w.started().await;
    let first = w.f.stub_calls().into_iter().find(|c| c["event"] == "argv" && c["role"] == "worker").unwrap();
    assert_eq!(first["member"], "opencode");
    w.over().await;
    w.f.shutdown_current().await;
}

// Nobody of the list may any more, and somebody who is not on it could: the user is asked, and told which limit it was.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_off_the_list_steps_in_for_those_who_may_not() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    w.settled().await;
    let shut = [("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false})), ("claude", json!({"canWrite": false}))];
    w.organize(true, &shut).await;
    w.away = vec!["codebuddy"];
    w.show_up();
    drop(busy);
    super::super::dispatch::schedule(&w.state);
    let began = Instant::now();
    while !w.waits(&w.run(1).await).await {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        assert_eq!(w.judge(), 0, "somebody stepped in");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let line = w.thread(1, "a1").await["latestLine"].as_str().unwrap().to_string();
    assert!(line.contains("现在可以用的是 GEMINI") && line.contains("“CODEX”的职位“员工”不允许接要改文件的任务"), "{line}");
    let preview = w.preview(&w.run(1).await).await;
    let offers = preview["suggestion"]["alternatives"].as_array().unwrap();
    assert_eq!(offers.iter().map(|o| &o["id"]).collect::<Vec<_>>(), ["gemini"], "{preview}");
    // It can be stopped all the while.
    w.stop().await;
    assert_eq!(w.judge(), 0);
    w.f.shutdown_current().await;
}

// One task a member and run: the second goes to the next one, counted from what was really started. Loosened after the
// approval, the run stays under what it began with.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_gets_no_more_tasks_of_a_run_than_its_position_says() {
    let one_task = json!({"maxTasksPerRun": 1});
    for after in [one_task.clone(), json!({})] {
        let mut w = two().await;
        w.organize(true, &[("codex", one_task.clone())]).await;
        w.card(1).await;
        w.script(1, 0, "PASS");
        changed_before_the_start(&mut w, json!({}), &[("codex", after.clone())]).await.unwrap();
        let began = Instant::now();
        while w.run(1).await["attempts"].as_array().is_none_or(|a| a.len() < 2) {
            assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let who: Vec<Value> = w.run(1).await["attempts"].as_array().unwrap().iter().map(|a| a["agentId"].clone()).collect();
        assert_eq!(who, ["codex", "opencode"], "{after}");
        w.over().await;
        w.judge();
        w.f.shutdown_current().await;
    }
}

// One member has worked, so the yes is used up. The rest is interrupted with the reason; it can be gone on with as soon
// as somebody may do it, without doing the first task again.
#[tokio::test(flavor = "multi_thread")]
async fn what_positions_stop_after_the_first_member_can_be_gone_on_with() {
    let mut w = two().await;
    w.organize(false, &[("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    w.sql(
        "CREATE TRIGGER closes AFTER UPDATE ON thread_nodes WHEN NEW.status = 'DONE'
           BEGIN UPDATE org_settings SET enforced = 1 WHERE id = 1; END;"
            .into(),
    )
    .await;
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.ends(1).await;
    assert_eq!((w.judge(), &run["phase"]), (1, &json!("INTERRUPTED")), "{run}");
    let told = run["summary"].as_str().unwrap();
    assert!(told.contains("有 1 项没有开始") && told.contains("“b1”：“CODEX”的职位“员工”不允许接要改文件的任务"), "{told}");
    assert!(w.thread(1, "b1").await["latestLine"].as_str().unwrap().starts_with(super::super::dispatch::BARRED));
    // While nobody may, going on is not offered, and the reason is.
    let seen = w.preview(&run).await;
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    assert!(seen["actions"].as_array().unwrap().contains(&json!("end")), "{seen}");
    assert!(seen["reason"].as_str().unwrap().starts_with("现在继续不了：“b1”按组织架构不能派工。“CODEX”的职位"), "{seen}");
    w.sql("DROP TRIGGER closes;".into()).await;
    w.enforce(false).await;
    w.go_on().await;
    w.over().await;
    w.judge();
    let run = w.run(1).await;
    let of = |task: &str| run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task).count();
    assert_eq!((of("a1"), of("b1")), (1, 1), "{run}");
    w.f.shutdown_current().await;
}

// Whom the recovery list offers a task counts as taking it over, at the click too: that the member takes no part in
// automatic dispatch, which is how the task came before, does not refuse the click.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_gives_a_task_to_one_who_may_only_take_over() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    w.settled().await;
    let shut =
        [("codex", json!({"canWrite": false})), ("opencode", json!({"autoDispatch": false})), ("claude", json!({"canWrite": false}))];
    w.organize(true, &shut).await;
    // Somebody new could do it as it came, so the user is asked who does.
    w.away = vec!["codebuddy"];
    w.show_up();
    drop(busy);
    super::super::dispatch::schedule(&w.state);
    let began = Instant::now();
    while !w.waits(&w.run(1).await).await {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        assert_eq!(w.judge(), 0, "somebody stepped in");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let preview = w.preview(&w.run(1).await).await;
    let offers = preview["suggestion"]["alternatives"].as_array().unwrap();
    let offer = offers.iter().find(|o| o["id"] == "opencode").unwrap_or_else(|| panic!("not offered: {preview}"));
    let click = json!({"action": "reassign", "taskId": preview["suggestion"]["taskId"], "agentId": "opencode", "shown": offer["shown"],
        "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": "over"});
    assert_eq!(click["taskId"], "a1", "{preview}");
    let answer = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &click).await;
    assert!(answer.is_ok(), "refused: {:?}", answer.map_err(|e| e.message));
    w.agreed.insert("a1".into(), offer["routes"].as_array().unwrap().clone());
    let began = Instant::now();
    while w.judge() == 0 {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let first = w.f.stub_calls().into_iter().find(|c| c["event"] == "argv" && c["role"] == "worker").unwrap();
    assert_eq!(first["member"], "opencode");
    w.stop().await;
    w.f.shutdown_current().await;
}

// Positions that close after everything was looked at, when the click on "go on" is taken: they are read again there, so
// the click is refused and nothing of the run has changed.
#[tokio::test(flavor = "multi_thread")]
async fn positions_are_read_again_where_the_click_to_go_on_is_taken() {
    const CLOSE: &str = "UPDATE org_settings SET enforced = 1 WHERE id = 1; END;";
    let mut w = two().await;
    w.organize(false, &[("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    w.sql(format!("CREATE TRIGGER closes AFTER UPDATE ON thread_nodes WHEN NEW.status = 'DONE' BEGIN {CLOSE}")).await;
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.ends(1).await;
    assert_eq!((w.judge(), &run["phase"]), (1, &json!("INTERRUPTED")), "{run}");
    w.sql("DROP TRIGGER closes;".into()).await;
    w.enforce(false).await;
    let was = w.run(1).await;
    let seen = w.preview(&was).await;
    assert!(seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    // The claim is the first thing the transaction of the click writes.
    w.sql(format!("CREATE TRIGGER closes AFTER INSERT ON app_settings WHEN NEW.key LIKE 'recovery_claim:%' BEGIN {CLOSE}")).await;
    let click = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "late",
        "shown": seen["shown"]});
    let answer = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &click).await;
    assert_eq!(answer.map_err(|e| e.code), Err(Some("ORG_ASSIGNMENT_REFUSED")));
    assert!(w.run(1).await == was, "the run is another one");
    assert_eq!(w.judge(), 0, "somebody was started");
    // Still open after all: the same run goes on with one click.
    w.sql("DROP TRIGGER closes;".into()).await;
    w.go_on().await;
    w.over().await;
    w.judge();
    w.f.shutdown_current().await;
}

// While another task of the run is at work, its end looks again: the task says why it waits, and starts when it may.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_nobody_may_do_is_looked_at_again_after_the_one_at_work() {
    let mut w = two().await;
    w.organize(false, &[("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false}))]).await;
    w.card(1).await;
    w.sql(
        "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.proposedTasks[1].dependsOn', json('[]')) WHERE id = 'm1';"
            .into(),
    )
    .await;
    w.script(1, 0, "PASS");
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    w.settled().await;
    let (run, _) = w.registry().run("run_p1").unwrap();
    run.lock().await.states.insert("a1".into(), super::super::managed::TaskState::Running);
    w.enforce(true).await;
    super::super::dispatch::schedule(&w.state);
    let began = Instant::now();
    while !w.thread(1, "b1").await["latestLine"].as_str().unwrap().contains("正在做的任务结束后会再看一次") {
        assert!(began.elapsed() < LIMIT, "{}", w.thread(1, "b1").await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let thread = w.thread(1, "b1").await;
    assert!(thread["latestLine"].as_str().unwrap().contains("不允许接要改文件的任务"), "{thread}");
    assert_eq!((&thread["status"], w.judge()), (&json!("PENDING"), 0));
    w.enforce(false).await;
    drop(busy);
    run.lock().await.states.insert("a1".into(), super::super::managed::TaskState::Pending);
    super::super::dispatch::schedule(&w.state);
    w.started().await;
    w.over().await;
    w.f.shutdown_current().await;
}

// A member named with @ who does not take that: no run is there, the session says why and stays as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_who_is_not_to_be_named_in_a_message_is_not_started() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({"mentionable": false}))]).await;
    let sid = w.f.session_id.clone();
    let before = w.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let request = super::super::intent::Request { content: "@codex 改 t1.txt", ..Default::default() };
    let directive = super::super::intent::parse(&request, &w.state.agents(None).await.unwrap());
    let assessment = super::super::complexity::Assessment { mode: "auto".into(), level: Level::Medium, score: 0, reasons: vec![] };
    let told = mention::dispatch(&w.state, &before, &directive, &assessment, vec![], "m_user").await.unwrap_err();
    assert!(told.starts_with("没有派工：“CODEX”的职位“员工”不接受用 @ 直接派活"), "{told}");
    let sid = w.f.session_id.clone();
    let read = move |conn: &mut rusqlite::Connection| {
        Ok((repo::list_threads(conn, &sid)?, repo::get_session(conn, &sid)?.unwrap(), repo::list_messages(conn, &sid)?))
    };
    let (threads, session, messages) = w.state.db.call(read).await.unwrap();
    assert_eq!((threads.len(), &session["planStatus"], w.judge()), (0, &before["planStatus"], 0));
    assert_eq!(messages.last().unwrap()["content"], json!(told));
    w.f.shutdown_current().await;
}

// The rest of a run goes to the next one of the list once the first may not any more. That is taking over: he starts though
// he takes no part in automatic dispatch, which is how the task came, and does not start where he may not take over.
#[tokio::test(flavor = "multi_thread")]
async fn the_rest_of_a_run_goes_to_who_may_take_over() {
    for (instead, starts) in [(json!({"autoDispatch": false}), true), (json!({"autoDispatch": false, "recoveryPickable": false}), false)] {
        let mut w = two().await;
        w.organize(false, &[("codex", json!({"autoDispatch": false})), ("opencode", instead.clone())]).await;
        w.card(1).await;
        w.script(1, 0, "PASS");
        w.sql(
            "CREATE TRIGGER closes AFTER UPDATE ON thread_nodes WHEN NEW.status = 'DONE'
               BEGIN UPDATE org_settings SET enforced = 1 WHERE id = 1; END;"
                .into(),
        )
        .await;
        let (_, request) = w.shown_with(1, json!({})).await;
        w.press(&request).await.unwrap();
        let run = w.ends(1).await;
        assert_eq!((w.judge(), &run["phase"]), (1, &json!("INTERRUPTED")), "{run}");
        w.sql("DROP TRIGGER closes;".into()).await;
        let seen = w.preview(&run).await;
        let can = seen["actions"].as_array().unwrap().contains(&json!("resume"));
        assert_eq!(can, starts, "{instead}: {seen}");
        if !starts {
            assert!(seen["reason"].as_str().unwrap().contains("“OPENCODE”的职位“顾问”不允许接手中断的任务"), "{seen}");
            w.f.shutdown_current().await;
            continue;
        }
        w.go_on().await;
        w.over().await;
        w.judge();
        let run = w.run(1).await;
        let did: Vec<_> = run["attempts"].as_array().unwrap().iter().map(|a| (a["taskId"].clone(), a["agentId"].clone())).collect();
        assert_eq!(did, [(json!("a1"), json!("codex")), (json!("b1"), json!("opencode"))], "{run}");
        // Of a1 too, which is done: it is he who would do it again, were it sent back.
        assert_eq!(run["taskWays"], json!({"a1": "recovery", "b1": "recovery"}), "{run}");
        w.f.shutdown_current().await;
    }
}

// Rows that cannot be read are no permission: not on the card, not at the approval, and not while a run waits.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_that_cannot_be_read_lets_nobody_start() {
    const SPOIL: &str = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json));";
    const MEND: &str = "UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was');";
    let mut w = two().await;
    w.organize(true, &[("codex", json!({}))]).await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    w.sql(SPOIL.into()).await;
    let (card, request) = w.shown_with(1, json!({})).await;
    assert_eq!(card["routes"], json!({"a1": [], "b1": []}));
    let no = w.press(&request).await.unwrap_err();
    assert_eq!((no.code, no.message.contains(org::unreadable::REFUSED)), (Some("ORG_UNREADABLE"), true), "{}", no.message);
    assert_eq!((w.status(1).await, w.run(1).await), (json!("PENDING"), Value::Null));
    w.sql(MEND.into()).await;
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    w.settled().await;
    w.sql(SPOIL.into()).await;
    drop(busy);
    super::super::dispatch::schedule(&w.state);
    w.comes_back(1).await;
    waits_again(&mut w, 1, "unreadable").await;
    w.sql(MEND.into()).await;
    starts_once(&mut w, 1, "readable").await;
    w.f.shutdown_current().await;
}

// Somebody whose position is not there any more may do nothing himself and holds up nobody else, be he installed or
// not: the card names others, and the yes starts them for every task.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_that_is_gone_holds_up_nobody_but_its_member() {
    // CodeBuddy is not installed; codex would come first.
    for (who, does) in [("codebuddy", "codex"), ("codex", "opencode")] {
        let mut w = two().await;
        w.organize(true, &[(who, json!({}))]).await;
        let gone = format!("UPDATE org_members SET position_id = 'pos.gone' WHERE agent_id = '{who}'");
        w.sql(format!("PRAGMA foreign_keys = OFF; {gone}; PRAGMA foreign_keys = ON;")).await;
        w.card(1).await;
        w.script(1, 0, "PASS");
        let (card, request) = w.shown_with(1, json!({})).await;
        assert_eq!(card["limits"], json!({"refused": [], "nobody": []}), "{who}");
        assert!(!card["routes"].to_string().contains(&format!("\"agentId\":\"{who}\"")), "{who}: {card}");
        w.press(&request).await.unwrap();
        let began = Instant::now();
        while w.run(1).await["attempts"].as_array().is_none_or(|a| a.len() < 2) {
            assert!(began.elapsed() < LIMIT, "{who}: {}", w.run(1).await);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let run = w.run(1).await;
        let did: Vec<&Value> = run["attempts"].as_array().unwrap().iter().map(|a| &a["agentId"]).collect();
        assert_eq!(did, [does, does], "{who}: {run}");
        w.over().await;
        w.judge();
        w.f.shutdown_current().await;
    }
}

// With nothing enforced a card says and signs what it did before there were positions, whatever they are.
#[tokio::test(flavor = "multi_thread")]
async fn while_nothing_is_enforced_a_card_is_what_it_was() {
    let mut w = two().await;
    w.card(1).await;
    let (was, _) = w.shown_with(1, json!({})).await;
    assert_eq!(was["limits"], Value::Null);
    let shut = json!({"canWrite": false, "roles": [], "autoDispatch": false});
    w.organize(false, &[("codex", shut.clone()), ("opencode", shut.clone()), ("claude", shut)]).await;
    let (is, request) = w.shown_with(1, json!({})).await;
    assert_eq!(is.to_string(), was.to_string());
    // The place of the positions in it is that of `null`, as it was kept for them.
    let nothing = crate::util::hex(&<sha2::Sha256 as sha2::Digest>::digest(b"null"))[..32].to_string();
    assert_eq!(is["digest"].as_str().unwrap().split('-').nth(4), Some(nothing.as_str()));
    w.press(&request).await.unwrap();
    w.started().await;
    w.over().await;
    w.f.shutdown_current().await;
}

#[path = "position_flow_tests.rs"]
mod position;
