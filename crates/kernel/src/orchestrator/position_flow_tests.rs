//! What positions say of the work itself (R7), in whole runs with stand-in tools: a message with @, a rework after the
//! review, and the recovery card of a run whose positions changed since.

use super::*;

/// The script of a round in which each of `files` is written by the task it belongs to.
fn write(w: &World, files: &[(&str, &[&str], i64)], verdict: &str) {
    let rule = |(task, files, exit): &(&str, &[&str], i64)| {
        let write: serde_json::Map<String, Value> =
            files.iter().map(|f| (f.to_string(), json!(format!("{task} {verdict} {exit}\n")))).collect();
        json!({"match": format!("[执行单] {task} "), "exit": exit, "lines": ["已经按要求全部处理完了，没有别的需要说明。"], "lineDelayMs": 1, "write": write})
    };
    let script = json!({"review": {"verdict": verdict}, "workers": files.iter().map(rule).collect::<Vec<_>>()});
    std::fs::write(w.f.root.join("script.json"), script.to_string()).unwrap();
}

impl World {
    async fn comes_to(&self, round: usize, phases: &[&str]) -> Value {
        let began = Instant::now();
        loop {
            let run = self.run(round).await;
            let over = self.registry().run(&format!("run_p{round}")).is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst));
            if over && phases.contains(&run["phase"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(began.elapsed() < LIMIT, "does not come to {phases:?}: {run}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    async fn over_by_itself(&self) {
        let began = Instant::now();
        while self.registry().all().iter().any(|(_, c)| !c.feedback.load(Ordering::SeqCst)) {
            assert!(began.elapsed() < LIMIT, "does not end");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Approves the card of round 1. Its first task is done, the second kept back by positions of that moment.
    async fn half_done(&mut self) -> Value {
        self.organize(false, &[("codex", json!({"canWrite": false})), ("opencode", json!({"canWrite": false}))]).await;
        self.card(1).await;
        write(self, &[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
        let trigger = "CREATE TRIGGER closes AFTER UPDATE ON thread_nodes WHEN NEW.status = 'DONE'
            BEGIN UPDATE org_settings SET enforced = 1 WHERE id = 1; END;";
        self.sql(trigger.into()).await;
        let (_, request) = self.shown_with(1, json!({})).await;
        self.press(&request).await.unwrap();
        let run = self.ends(1).await;
        self.sql("DROP TRIGGER closes;".into()).await;
        assert_eq!((self.judge(), &run["phase"]), (1, &json!("INTERRUPTED")), "{run}");
        run
    }

    async fn give(&mut self, preview: &Value, member: &str, key: &str) -> Result<Value, crate::error::ApiError> {
        let suggestion = &preview["suggestion"];
        let offer =
            suggestion["alternatives"].as_array().unwrap().iter().find(|o| o["id"] == member).unwrap_or_else(|| panic!("{preview}"));
        let click = json!({"action": "reassign", "taskId": suggestion["taskId"], "agentId": member, "shown": offer["shown"],
            "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": key});
        self.agreed.insert(suggestion["taskId"].as_str().unwrap().into(), offer["routes"].as_array().unwrap().clone());
        recovery_ops::confirm(&self.state, &self.f.session_id, "run_p1", &click).await
    }
}

fn who(run: &Value, task: &str) -> Vec<Value> {
    run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task).map(|a| a["agentId"].clone()).collect()
}

fn row<'a>(preview: &'a Value, task: &str) -> &'a Value {
    preview["tasks"].as_array().unwrap().iter().find(|t| t["id"] == task).unwrap()
}

fn has(preview: &Value, action: &str) -> bool {
    preview["actions"].as_array().unwrap().contains(&json!(action))
}

// Named with @ a task has no files of its own: the member is told those of its position, and held to them.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_named_in_a_message_changes_only_what_its_position_allows() {
    let cases: [(bool, Value, &[&str], bool); 4] = [
        (true, json!({"writeScope": ["src/"]}), &["src/a.txt", "docs/b.txt"], false),
        (true, json!({"canWrite": false}), &["src/a.txt"], false),
        (true, json!({"canWrite": false}), &[], true),
        (false, json!({"writeScope": ["src/"]}), &["docs/b.txt"], true),
    ];
    for (enforced, grants, files, taken) in cases {
        let mut w = two().await;
        w.organize(enforced, &[("codex", grants.clone())]).await;
        write(&w, &[("direct", files, 0)], "PASS");
        let head = git(&w.f.workspace, &["rev-parse", "HEAD"]);
        w.mention("codex", Level::Medium).await;
        w.over_by_itself().await;
        assert_eq!(w.judge(), 1, "done once and not again");
        let sid = w.f.session_id.clone();
        let read = move |conn: &mut rusqlite::Connection| Ok((repo::list_threads(conn, &sid)?, repo::list_messages(conn, &sid)?));
        let (threads, messages) = w.state.db.call(read).await.unwrap();
        let thread = threads.into_iter().find(|t| t["agentId"] == "codex").unwrap();
        assert_eq!(thread["status"], if taken { "DONE" } else { "FAILED" }, "{thread}");
        let order = thread["executionSpec"].as_str().unwrap();
        let told = if enforced && files.len() == 2 { "\n[写入范围] 只能修改 src/，" } else { "\n[写入范围] 只读" };
        assert_eq!(order.contains(told), enforced, "{order}");
        assert_eq!(order.contains("[写入范围]"), enforced, "{order}");
        if !taken {
            let last = messages.iter().rfind(|m| m["type"] == "EXECUTION_FEEDBACK").unwrap()["content"].as_str().unwrap();
            assert!(last.contains("成员改了职位不许改的文件，没有收下：") && last.contains(files.last().unwrap()), "{last}");
            assert!(last.contains("“CODEX”的职位“员工”") && last.contains("未合入"), "{last}");
        }
        assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "the project");
        assert_eq!(git(&w.f.workspace, &["status", "--porcelain"]), "", "its files");
        w.f.shutdown_current().await;
    }
}

// The review sends the work back, and the position lets nobody try again: the run ends, and says for whom.
#[tokio::test(flavor = "multi_thread")]
async fn a_rework_the_position_has_no_try_for_is_not_begun() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({"maxAttempts": 1}))]).await;
    w.card(1).await;
    w.script(1, 0, "NEEDS_REWORK");
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.comes_to(1, &["NEEDS_REWORK", "BLOCKED"]).await;
    assert_eq!((who(&run, "a1"), who(&run, "b1")), (vec![json!("codex")], vec![json!("codex")]));
    let told = run["summary"].as_str().unwrap();
    assert!(told.contains("a1 1/1（“CODEX”的职位“员工”规定每个任务最多做 1 次，这个任务已经做了 1 次。"), "{told}");
    let thread = w.thread(1, "a1").await;
    assert_eq!((&thread["attempt"], &thread["maxAttempts"]), (&json!(1), &json!(1)));
    assert_eq!(run["attemptLimits"], json!({"a1": 6, "b1": 6}));
    w.f.shutdown_current().await;
}

// Who has no try left at a task is on none of its lists; the next one of the list is, with the tries of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_without_a_try_left_is_not_chosen() {
    let mut w = two().await;
    w.half_done().await;
    let attempt = |after: Value, invalidated: bool| json!({"id": "x", "taskId": "b1", "agentId": "codex", "after": after, "invalidated": invalidated});
    let read = async |attempts: Vec<Value>, lock: Option<&'static str>| {
        let st = w.state.clone();
        w.state
            .db
            .call(move |conn| {
                let run = runs::get_run(conn, "run_p1")?.unwrap();
                let task = run["tasks"][1].clone();
                let positions = lineup::Positions::of_run(conn, "run_p1", &attempts);
                let crew = lineup::Crew::read(&st, conn, "claude", None, None, positions)?;
                let names: Vec<Value> = lineup::shown(&crew.entries(&task, lock)).iter().map(|e| e["agentId"].clone()).collect();
                Ok((names, crew.barred(&task, lock)))
            })
            .await
            .unwrap()
    };
    for enforced in [true, false] {
        w.organize(enforced, &[("codex", json!({"maxAttempts": 1})), ("opencode", json!({"maxAttempts": 2}))]).await;
        let one = || vec![attempt(Value::Null, false)];
        assert!(read(vec![], None).await.0.contains(&json!("codex")));
        let (names, barred) = read(one(), None).await;
        assert_eq!((names.contains(&json!("codex")), names.contains(&json!("opencode")), barred), (!enforced, true, None), "{names:?}");
        let (names, barred) = read(one(), Some("codex")).await;
        assert_eq!((names.is_empty(), barred.is_some()), (enforced, enforced));
        // Delivered and still good: nobody is asked for it. Sent back, the tries count.
        assert!(read(vec![attempt(json!("sha"), false)], None).await.0.contains(&json!("codex")));
        assert_eq!(read(vec![attempt(json!("sha"), true)], None).await.0.contains(&json!("codex")), !enforced);
        let (_, barred) = read([one(), one()].concat(), None).await;
        assert_eq!(barred.is_some_and(|why| why.contains("最多做 1 次") && why.contains("最多做 2 次")), enforced);
    }
    w.f.shutdown_current().await;
}

// Narrowed since a task was delivered, its member may not change those files any more: the card says so, and somebody
// who may can take the task over. The user's own merge is not stopped, but told.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_delivery_outside_of_todays_position_has_a_way_out() {
    let mut w = two().await;
    let run = w.half_done().await;
    w.enforce(false).await;
    let before = w.preview(&run).await;
    assert!(has(&before, "resume") && row(&before, "a1")["status"] == "reuse", "{before}");

    // Nobody else may: only the end is left, with the reason.
    w.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({"canWrite": false}))]).await;
    let seen = w.preview(&run).await;
    assert_eq!((&seen["actions"], &row(&seen, "a1")["status"]), (&json!(["end"]), &json!("blocked")), "{seen}");
    let why = seen["reason"].as_str().unwrap();
    assert!(why.starts_with("现在继续不了：“b1”按组织架构不能派工。"), "{why}");
    assert!(why.contains("“a1”以前交回的改动，现在的职位不许改了：a1.txt。“CODEX”的职位“员工”或个人限制只允许改 docs/"), "{why}");
    assert!(why.contains("没有可以改派的成员") && why.contains("结束这一轮"), "{why}");

    // Off again, the card is what it was.
    w.enforce(false).await;
    assert_eq!(w.preview(&run).await.to_string(), before.to_string());

    // Another one may. By the click he may not any more: nothing changes.
    let narrowed = ("codex", json!({"writeScope": ["docs/"]}));
    w.organize(true, &[narrowed.clone(), ("opencode", json!({}))]).await;
    let seen = w.preview(&run).await;
    assert_eq!(seen["actions"], json!(["end", "reassign"]), "{seen}");
    assert_eq!((&seen["suggestion"]["kind"], &seen["suggestion"]["alternatives"][0]["id"]), (&json!("offline"), &json!("opencode")));
    w.organize(true, &[narrowed.clone(), ("opencode", json!({"recoveryPickable": false}))]).await;
    assert!(w.give(&seen, "opencode", "k1").await.is_err());
    assert_eq!(w.run(1).await, run);
    w.organize(true, &[narrowed.clone(), ("opencode", json!({}))]).await;
    let seen = w.preview(&run).await;
    w.give(&seen, "opencode", "k2").await.map_err(|e| e.message).unwrap();
    let seen = w.preview(&w.run(1).await).await;
    assert!(has(&seen, "resume"), "{seen}");
    assert_eq!((&row(&seen, "a1")["status"], &row(&seen, "a1")["agentId"]), (&json!("retry"), &json!("opencode")), "{seen}");
    // Narrowed after he got it, he cannot answer for those files either: it is held as it was before.
    w.organize(true, &[narrowed.clone(), ("opencode", json!({"writeScope": ["docs/"]}))]).await;
    let shut = w.preview(&w.run(1).await).await;
    assert_eq!((&shut["actions"], &row(&shut, "a1")["status"]), (&json!(["end"]), &json!("blocked")), "{shut}");
    assert!(shut["reason"].as_str().unwrap().contains("“a1”以前交回的改动，现在的职位不许改了：a1.txt"), "{shut}");
    w.organize(true, &[narrowed.clone(), ("opencode", json!({}))]).await;
    assert_eq!(w.preview(&w.run(1).await).await.to_string(), seen.to_string());
    // He writes something else into the same file.
    write(&w, &[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    std::fs::write(
        w.f.root.join("script.json"),
        std::fs::read_to_string(w.f.root.join("script.json")).unwrap().replace("a1 PASS 0", "a1 again"),
    )
    .unwrap();
    for task in seen["tasks"].as_array().unwrap() {
        w.agreed.insert(task["id"].as_str().unwrap().into(), task["routes"].as_array().unwrap().clone());
    }
    let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k3", "shown": seen["shown"]});
    recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &go).await.map_err(|e| e.message).unwrap();
    let done = w.comes_to(1, &["REVIEWED", "BLOCKED", "NEEDS_REWORK"]).await;
    w.judge();
    assert_eq!((&done["phase"], who(&done, "a1")), (&json!("REVIEWED"), vec![json!("codex"), json!("opencode")]), "{done}");

    // Closed once more. What waits is the user's own merge.
    let plain = w.preview(&done).await;
    w.organize(true, &[narrowed, ("opencode", json!({"writeScope": ["docs/"]}))]).await;
    let seen = w.preview(&done).await;
    assert_eq!((has(&seen, "publish"), &seen["actions"]), (true, &plain["actions"]), "{seen}");
    let why = seen["reason"].as_str().unwrap();
    assert!(why.starts_with(plain["reason"].as_str().unwrap()) && why.contains("现在的职位已经不许改其中的文件：a1.txt"), "{why}");
    w.f.shutdown_current().await;
}

// It broke off, and its position gives no second try: the reason is the position's number, and another member can.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_the_position_has_no_try_for_can_be_given_away() {
    let mut w = one(&[("codex", Some("gpt-5-mini")), ("opencode", Some("x:free"))], json!({"enabled": true})).await;
    w.away = vec!["codebuddy", "gemini"];
    w.show_up();
    w.organize(true, &[("codex", json!({"maxAttempts": 1})), ("opencode", json!({"autoDispatch": false}))]).await;
    w.card(1).await;
    write(&w, &[("a1", &["a1.txt"], 1), ("b1", &["b1.txt"], 0)], "PASS");
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.ends(1).await;
    assert_eq!((w.judge(), &run["phase"], who(&run, "a1")), (1, &json!("INTERRUPTED"), vec![json!("codex")]), "{run}");
    let seen = w.preview(&run).await;
    let a1 = row(&seen, "a1");
    assert_eq!((&a1["status"], &a1["attempts"], &a1["remaining"]), (&json!("blocked"), &json!(1), &json!(0)), "{seen}");
    assert_eq!(w.thread(1, "a1").await["maxAttempts"], 1);
    assert!(a1["reason"].as_str().unwrap().contains("规定每个任务最多做 1 次，这个任务已经做了 1 次"), "{a1}");
    assert_eq!(seen["actions"], json!(["end", "reassign"]), "{seen}");
    let offer = &seen["suggestion"]["alternatives"][0];
    assert_eq!((&offer["id"], &offer["remaining"]), (&json!("opencode"), &json!(2)), "{seen}");
    // Off, the member itself may go on.
    w.enforce(false).await;
    let off = w.preview(&run).await;
    assert!(has(&off, "resume") && row(&off, "a1")["remaining"] == 2, "{off}");
    w.enforce(true).await;
    let seen = w.preview(&run).await;
    w.give(&seen, "opencode", "k1").await.map_err(|e| e.message).unwrap();
    let seen = w.preview(&w.run(1).await).await;
    assert!(has(&seen, "resume"), "{seen}");
    assert_eq!(row(&seen, "a1")["agentId"], "opencode");
    w.f.shutdown_current().await;
}

// Fix A: a delivery refused by position at stage time leaves a recovery card naming files, position and reason,
// keeps the worktree directory intact, and offers reassign / relax-and-recollect / end.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_refused_by_position_leaves_a_recovery_card() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    w.card(1).await;
    write(&w, &[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&w.f.workspace, &["rev-parse", "HEAD"]);
    let trigger = "CREATE TRIGGER narrow_before_stage AFTER UPDATE ON thread_nodes
        WHEN NEW.status = 'REVIEWING' AND NEW.agent_id = 'codex'
        BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;";
    w.sql(trigger.into()).await;
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.comes_to(1, &["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    w.sql("DROP TRIGGER narrow_before_stage;".into()).await;
    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move");
    assert_eq!(run["phase"], "INTERRUPTED", "refused delivery must leave an interrupted run for recovery: {run}");
    assert!(recovery::visible(&w.state, &run), "refused delivery must be visible in recovery list: {run}");

    let seen = w.preview(&run).await;
    let a1 = row(&seen, "a1");
    assert_eq!(a1["status"], "blocked", "{seen}");
    let a1_reason = a1["reason"].as_str().unwrap();
    assert!(a1_reason.contains("a1.txt") && a1_reason.contains("员工") && a1_reason.contains("只允许改 docs/"), "{a1_reason}");
    let worktree = a1["worktree"].as_str().unwrap_or_default();
    assert!(!worktree.is_empty() && std::path::Path::new(worktree).join("a1.txt").is_file(), "worktree must be kept: {a1}");
    assert!(has(&seen, "end") && has(&seen, "reassign"), "must offer end and reassign: {seen}");
    assert_eq!(seen["suggestion"]["alternatives"][0]["id"], "opencode", "{seen}");

    // Relax codex's position back to unrestricted: now resume (re-collect) is offered and succeeds.
    w.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = w.preview(&run).await;
    assert!(has(&relaxed, "resume") && has(&relaxed, "end"), "relaxed position must offer resume: {relaxed}");
    assert_eq!(row(&relaxed, "a1")["status"], "retry", "{relaxed}");
    for task in relaxed["tasks"].as_array().unwrap() {
        w.agreed.insert(task["id"].as_str().unwrap().into(), task["routes"].as_array().unwrap().clone());
    }
    let go = json!({"action": "resume", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"], "idempotencyKey": "k-relax", "shown": relaxed["shown"]});
    recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &go).await.map_err(|e| e.message).unwrap();
    let done = w.comes_to(1, &["REVIEWED", "BLOCKED", "NEEDS_REWORK"]).await;
    assert_eq!(done["phase"], "REVIEWED", "{done}");
    w.f.shutdown_current().await;
}

// Fix B: after staging and review, narrowing the member's position before merge stops the automatic merge
// after taking the merge lock, leaves the user branch untouched, and leaves a recovery card offering
// `["end", "publish"]` with `positionNotice` and a `shown` digest (consistent with local folder projects)
// so the user can review the out-of-scope files and explicitly confirm publishing.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_narrowed_before_merge_stops_the_merge_as_a_recovery_card() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    w.card(1).await;
    write(&w, &[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&w.f.workspace, &["rev-parse", "HEAD"]);
    let trigger = "CREATE TRIGGER narrow_before_merge_ins AFTER INSERT ON app_settings
        WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
        BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;
        CREATE TRIGGER narrow_before_merge_upd AFTER UPDATE ON app_settings
        WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
        BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;";
    w.sql(trigger.into()).await;
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.comes_to(1, &["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    w.sql("DROP TRIGGER narrow_before_merge_ins; DROP TRIGGER narrow_before_merge_upd;".into()).await;

    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move when position narrowed before merge");
    assert_eq!(git(&w.f.workspace, &["status", "--porcelain"]), "", "user workspace must stay clean");
    assert_eq!(run["phase"], "INTERRUPTED", "pre-merge position refusal must stop as an interrupted run: {run}");
    assert!(recovery::visible(&w.state, &run), "must leave a recovery card: {run}");

    let seen = w.preview(&run).await;
    assert_eq!(seen["actions"], json!(["end", "publish"]), "actions must be exactly end and publish: {seen}");
    assert_eq!(row(&seen, "a1")["status"], "reuse", "{seen}");
    assert_eq!(row(&seen, "b1")["status"], "reuse", "{seen}");

    let notices = seen["positionNotice"].as_array().expect("positionNotice must be present");
    assert_eq!(notices.len(), 2, "must list both out-of-scope tasks: {seen}");
    assert_eq!(notices[0]["taskId"], "a1", "{seen}");
    assert_eq!(notices[0]["files"], json!(["a1.txt"]), "{seen}");
    assert_eq!(notices[1]["taskId"], "b1", "{seen}");
    assert_eq!(notices[1]["files"], json!(["b1.txt"]), "{seen}");
    for notice in notices {
        let r = notice["reason"].as_str().unwrap();
        assert!(r.contains("员工") && r.contains("只允许改 docs/"), "notice reason must name position and scope: {r}");
    }
    let card_reason = seen["reason"].as_str().unwrap();
    assert!(card_reason.contains("a1.txt、b1.txt"), "same member/reason must merge file names into one sentence: {card_reason}");
    assert_eq!(
        card_reason.matches("请留意，现在的职位已经不许改其中的文件：").count(),
        1,
        "same member/reason must not repeat sentence per task: {card_reason}"
    );
    let current_shown = seen["shown"].as_str().expect("shown must be present when positionNotice is non-empty").to_string();

    // Publish without `shown` -> rejected, user branch untouched.
    let no_shown =
        json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"], "idempotencyKey": "k-nbm-missing"});
    let err_missing = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &no_shown).await.unwrap_err();
    assert_eq!(err_missing.code, Some(shown::MISSING), "{err_missing:?}");
    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move on missing shown");

    // Obtain a stale `shown` (from a different position scope), restore `docs/`, and try publishing with it -> rejected.
    w.organize(true, &[("codex", json!({"writeScope": ["src/"]})), ("opencode", json!({}))]).await;
    let stale_shown = w.preview(&run).await["shown"].as_str().unwrap().to_string();
    assert_ne!(stale_shown, current_shown, "different scope reason must produce different shown");
    w.organize(true, &[("codex", json!({"writeScope": ["docs/"]})), ("opencode", json!({}))]).await;
    let with_stale = json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": "k-nbm-stale", "shown": stale_shown});
    let err_stale = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &with_stale).await.unwrap_err();
    assert_eq!(err_stale.code, Some(shown::CHANGED), "{err_stale:?}");
    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move on stale shown");

    // Publish with `shown` computed for a different run -> rejected, user branch untouched.
    let mut other_run = run.clone();
    other_run["runId"] = json!("run_other");
    let other_run_shown = shown::publish_git(&other_run, notices);
    assert_ne!(other_run_shown, current_shown);
    let with_other = json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": "k-nbm-other", "shown": other_run_shown});
    let err_other = recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &with_other).await.unwrap_err();
    assert_eq!(err_other.code, Some(shown::CHANGED), "{err_other:?}");
    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must not move on other-run shown");

    // Publish with current `shown` -> merges cleanly and lands both files on the user branch.
    let with_current = json!({"action": "publish", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
        "idempotencyKey": "k-nbm-ok", "shown": current_shown});
    recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &with_current).await.map_err(|e| e.message).unwrap();
    assert_ne!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head, "user branch must advance after confirmed publish");
    assert!(w.f.workspace.join("a1.txt").is_file() && w.f.workspace.join("b1.txt").is_file(), "both files must land on user branch");
    assert_eq!(w.run(1).await["phase"], "PUBLISHED");
    w.f.shutdown_current().await;
}

// Relaxing the position back after pre-merge narrowing clears `positionNotice` and lets `publish` proceed normally.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_narrowed_before_merge_then_relaxed_clears_notice_and_publishes() {
    let mut w = two().await;
    w.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    w.card(1).await;
    write(&w, &[("a1", &["a1.txt"], 0), ("b1", &["b1.txt"], 0)], "PASS");
    let head = git(&w.f.workspace, &["rev-parse", "HEAD"]);
    let trigger = "CREATE TRIGGER narrow_relax_ins AFTER INSERT ON app_settings
        WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
        BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;
        CREATE TRIGGER narrow_relax_upd AFTER UPDATE ON app_settings
        WHEN NEW.key = 'orchestration_run:run_p1' AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING'
        BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]')) WHERE id = 'pos_0000000000000000'; END;";
    w.sql(trigger.into()).await;
    let (_, request) = w.shown_with(1, json!({})).await;
    w.press(&request).await.unwrap();
    let run = w.comes_to(1, &["INTERRUPTED", "BLOCKED", "REVIEWED", "PUBLISHED"]).await;
    w.sql("DROP TRIGGER narrow_relax_ins; DROP TRIGGER narrow_relax_upd;".into()).await;
    assert_eq!(run["phase"], "INTERRUPTED", "{run}");
    assert_eq!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head);

    // Relax codex back to unrestricted -> `positionNotice` disappears and `publish` works without `shown`.
    w.organize(true, &[("codex", json!({})), ("opencode", json!({}))]).await;
    let relaxed = w.preview(&run).await;
    assert_eq!(relaxed["actions"], json!(["end", "publish"]), "{relaxed}");
    assert!(relaxed.get("positionNotice").is_none(), "positionNotice must be absent after relaxing: {relaxed}");
    assert!(relaxed.get("shown").is_none(), "shown must be absent for Git publish without notice: {relaxed}");

    let publish = json!({"action": "publish", "revision": relaxed["revision"], "expectedSha": relaxed["expectedSha"], "idempotencyKey": "k-nbm-relax-pub"});
    recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &publish).await.map_err(|e| e.message).unwrap();
    assert_ne!(git(&w.f.workspace, &["rev-parse", "HEAD"]), head);
    assert!(w.f.workspace.join("a1.txt").is_file() && w.f.workspace.join("b1.txt").is_file());
    assert_eq!(w.run(1).await["phase"], "PUBLISHED");
    w.f.shutdown_current().await;
}
