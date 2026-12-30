//! Every way in asks by its own limit, and before anything is begun: the dispatch advice, a team template, taking over on
//! the recovery card, `@` and the supervisor's tool (R5b). A refusal says who and why and leaves nothing behind.

use super::*;
use crate::error::ApiError;
use crate::orchestrator::shown;

const MEMBERS: [&str; 3] = ["gemini", "qwen", "kimi"];
/// P6 to P9: the limits of the ways in, with what is said of a member one of them is closed for.
const P6: (&str, &str) = ("advisable", "不参加派工建议");
const P7: (&str, &str) = ("mentionable", "不接受用 @ 直接派活");
const P8: (&str, &str) = ("mcpDispatchable", "不接受主控通过工具直接派活");
const P9: (&str, &str) = ("recoveryPickable", "不允许接手中断的任务");

fn shut(limit: (&str, &str)) -> Value {
    json!({ limit.0: false })
}

/// `limited`, with a task's folder free for everybody.
fn free(change: Value, members: &[&str]) -> Value {
    let mut org = limited(change.clone(), members);
    if change.get("writeScope").is_none() {
        org["positions"][0]["grants"]["writeScope"] = json!([]);
    }
    org
}

fn template(member: &str) -> Value {
    json!({ "schema": "agentflagship-team-v1", "name": "单人", "mode": "solo", "members": [{ "id": member, "roles": ["implement"] }],
        "routing": "by-role", "acceptance": { "independent": true, "checks": ["test"] } })
}

impl Started {
    /// A waiting plan of three tasks in a project in which a team template can be used.
    async fn waiting(&self) {
        let folder = self.folder();
        let policy = json!({ "cliReviewByWorkspace": { &folder: true }, "approvedVerificationChecksByWorkspace": { &folder: ["test"] } });
        self.f.state.db.call(move |conn| store::save_policy(conn, &policy)).await.unwrap();
        self.card(three()).await;
    }

    async fn advice(&self) -> Value {
        teams::preview(&self.f.state, &self.f.session, "p").await.unwrap()
    }

    async fn team(&self, member: &str) -> Result<Value, ApiError> {
        let context = teams::context(&self.f.state, &self.f.session, "p").await.unwrap();
        teams::team_shown(&context, &template(member))
    }

    /// The approval of the same template, with the card as it is shown with it.
    async fn team_approved(&self, member: &str) -> Result<(), approve::Refusal> {
        let context = teams::context(&self.f.state, &self.f.session, "p").await.unwrap();
        let stamp = teams::preview_team(&context, &template(member)).unwrap()["stamp"].clone();
        let mut request = json!({ "planId": "p", "messageId": "msg_p", "revisionCount": 0,
            "teamChoice": { "template": template(member), "stamp": stamp } });
        request["shown"] = shown::plan_card(&self.f.state, &self.f.session, "p", Some("msg_p"), &request).await.unwrap()["digest"].clone();
        approve::approve(&self.f.state, &self.f.session, &request).await
    }

    async fn name(&self, target: &str) -> Result<(), String> {
        let request = intent::Request {
            content: "改说明",
            skill_name: None,
            target_agent_id: Some(target),
            thinking_mode: None,
            disable_prerequisites: true,
            attachment_count: 0,
        };
        let directive = intent::parse(&request, &self.f.state.agents(None).await.unwrap());
        let assessment = Assessment { mode: "auto".into(), level: Level::High, score: 0, reasons: vec![] };
        mention::dispatch(&self.f.state, &self.session().await, &directive, &assessment, vec![], "m_user").await
    }

    async fn by_tool(&self, member: &str) -> Result<Value, ApiError> {
        self.unasked().await;
        let call = json!({ "agent_id": member, "task_title": "改说明", "execution_spec": "改 说明.txt" });
        tools::dispatch_worker(&self.f.state, &call, &self.f.session).await
    }

    /// The recovery card of the run.
    async fn recovery(&self, run_id: &str) -> Value {
        let run = self.stored(run_id).await;
        let roster = recovery::agents(&self.f.state, "claude").await;
        recovery::inspect(&self.f.state, &run, &roster, run["phase"] == "RUNNING").await.map_err(|e| e.message).unwrap().preview
    }

    fn uninstall(&self, id: &str) {
        self.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == id).for_each(|c| c["installed"] = json!(false));
    }

    /// An approved plan of the one task `a`, nobody named for it, that was cut off before it began; `first`, who was to do it,
    /// is not there any more.
    async fn left_alone(&self, first: &str) -> String {
        self.card(vec![task("a", first)]).await;
        self.approve(json!({})).await.unwrap();
        let run = self.stored("run_p").await;
        assert_eq!((&run["routes"]["a"][0]["agentId"], &run["taskWays"]), (&json!(first), &json!({ "a": "auto" })), "{run}");
        self.restart("run_p").await;
        self.uninstall(first);
        "run_p".into()
    }
}

fn ids(list: &Value, key: &str) -> Vec<String> {
    let mut ids: Vec<String> = list.as_array().into_iter().flatten().map(|v| v[key].as_str().unwrap().to_string()).collect();
    ids.sort_unstable();
    ids
}

// Each of the four closed for everybody closes its own way in and no other.
#[tokio::test(flavor = "multi_thread")]
async fn each_limit_closes_its_own_way_in_and_no_other() {
    for limit in [P6, P7, P8, P9] {
        let what = limit.0;
        let s = Started::new("entry-plan").await;
        s.organize(free(shut(limit), &MEMBERS)).await;
        s.waiting().await;
        let hint = s.advice().await["hints"][0].clone();
        let all = json!(["gemini", "kimi", "qwen"]);
        let (advised, refused) = if limit == P6 { (json!([]), all) } else { (all, json!([])) };
        assert_eq!((&hint["candidates"], json!(ids(&hint["refused"], "member"))), (&advised, refused), "{what}: {hint}");
        assert!(s.team("kimi").await.is_ok(), "{what}: a template names its members");
        s.f.end().await;

        let s = Started::new("entry-mention").await;
        s.organize(free(shut(limit), &MEMBERS)).await;
        assert_eq!(s.name("gemini").await.is_err(), limit == P7, "{what}");
        s.f.end().await;

        let s = Started::new("entry-mcp").await;
        s.organize(free(shut(limit), &MEMBERS)).await;
        assert_eq!(s.by_tool("gemini").await.is_err(), limit == P8, "{what}");
        s.f.end().await;

        let s = Started::new("entry-recovery").await;
        s.organize(free(json!({}), &MEMBERS)).await;
        let id = misnamed(&s).await;
        s.uninstall("kimi");
        s.organize(free(shut(limit), &MEMBERS)).await;
        let seen = s.recovery(&id).await;
        let offers = ids(&seen["suggestion"]["alternatives"], "id");
        assert_eq!(offers.is_empty(), limit == P9, "{what}: {seen}");
        s.f.end().await;
    }
}

// Who may do a task differs from task to task, and "nobody is free" is not "nobody may".
#[tokio::test(flavor = "multi_thread")]
async fn advice_names_for_each_task_whom_a_position_keeps_from_it() {
    let s = Started::new("entry-advice").await;
    s.organize(free(json!({ "writeScope": ["a/"] }), &["gemini"])).await;
    s.waiting().await;
    let hints = s.advice().await["hints"].clone();
    assert_eq!((&hints[0]["candidates"], hints[0].get("refused")), (&json!(["gemini", "kimi", "qwen"]), None), "{hints}");
    assert_eq!(hints[1]["candidates"], json!(["kimi", "qwen"]), "{hints}");
    assert_eq!(ids(&hints[1]["refused"], "member"), ["gemini"], "{hints}");
    let why = hints[1]["refused"][0]["message"].as_str().unwrap();
    assert!(why.starts_with("“gemini”的职位“员工”或个人限制只允许改指定的文件夹") && why.contains("设置 → 团队 → 组织架构"), "{why}");
    // Closed since: what was chosen of the old advice is not taken.
    let old = s.advice().await["stamp"].clone();
    s.organize(free(shut(P6), &MEMBERS)).await;
    let now = s.advice().await;
    assert_ne!(now["stamp"], old);
    let hint = &now["hints"][0];
    assert_eq!((&hint["reason"], hint.get("suggested")), (&json!("有空闲的成员，但按组织架构都不能推荐给这个任务。"), None));
    assert!(hint["refused"][0]["message"].as_str().unwrap().contains(P6.1), "{hint}");
    for member in MEMBERS {
        s.uninstall(member);
    }
    let hint = s.advice().await["hints"][0].clone();
    assert_eq!((&hint["reason"], hint.get("refused")), (&json!("没有空闲且额度可用的工作区 CLI。"), None));
    s.f.end().await;
}

// A template gives its tasks as the user does who names somebody. What its preview says, its approval says too, to all
// tasks at once; and a member who is only not to be suggested is let by both.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_is_told_before_what_its_approval_says() {
    let cases = [
        (json!({}), vec![]),
        (shut(P6), vec![]),
        (json!({ "autoDispatch": false }), vec![]),
        (json!({ "canWrite": false }), vec![("a", "P3"), ("b", "P3"), ("c", "P3")]),
        (json!({ "writeScope": ["a/"] }), vec![("b", "P10"), ("c", "P10")]),
        (json!({ "maxTasksPerRun": 1 }), vec![("b", "P12"), ("c", "P12")]),
    ];
    for (change, refused) in cases {
        let s = Started::new("entry-team").await;
        s.organize(free(change.clone(), &["kimi"])).await;
        s.waiting().await;
        let (before, after) = (s.team("kimi").await, s.team_approved("kimi").await);
        if refused.is_empty() {
            assert!(before.is_ok(), "{change}: {:?}", before.unwrap_err());
            assert!(after.is_ok(), "{change}: {}", after.unwrap_err().message);
            assert_eq!(s.stored("run_p").await["taskWays"], json!({ "a": "named", "b": "named", "c": "named" }), "{change}");
        } else {
            let before = before.expect_err(&format!("{change}: the preview says nothing"));
            let after = after.expect_err(&format!("{change}: approved")).answer();
            assert_eq!((before.code, after.code), (Some("ORG_ASSIGNMENT_REFUSED"), Some("ORG_ASSIGNMENT_REFUSED")), "{change}");
            assert_eq!(before.also("refusals"), after.also("refusals"), "{change}");
            let told = before.also("refusals").unwrap();
            let rules: Vec<_> = told.as_array().unwrap().iter().map(|r| (s_of(r, "taskId"), s_of(r, "rule"))).collect();
            assert_eq!(rules, refused, "{change}");
            let why = before.message.strip_prefix("这个模板现在用不了。").unwrap();
            assert!(after.message.ends_with(why) && why.contains("“kimi”的职位“员工”"), "{change}: {} / {why}", after.message);
            s.assert_nothing_began("team").await;
        }
        s.f.end().await;
    }
}

fn s_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap()
}

// The ready-made templates begin with somebody they can be used with.
#[tokio::test(flavor = "multi_thread")]
async fn a_ready_made_template_takes_whom_it_can_be_used_with() {
    let s = Started::new("entry-catalog").await;
    s.waiting().await;
    let first = async || {
        let context = teams::context(&s.f.state, &s.f.session, "p").await.unwrap();
        teams::catalog(&context)["builtins"][0]["template"]["members"][0]["id"].clone()
    };
    assert_eq!(first().await, "gemini");
    s.organize(free(json!({ "canWrite": false }), &["gemini"])).await;
    assert_eq!(first().await, "kimi");
    s.f.end().await;
}

// Refused before anything of the session or of the member is touched, and the reason stays in the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_mention_leaves_only_its_reason() {
    let s = Started::new("entry-at").await;
    s.organize(free(shut(P7), &["gemini"])).await;
    s.sql(
        "CREATE TABLE touched (what TEXT); CREATE TRIGGER touch AFTER UPDATE ON sessions WHEN NEW.plan_status = 'EXECUTING'
           BEGIN INSERT INTO touched VALUES (NEW.plan_status); END;"
            .into(),
    )
    .await;
    let touched = async || {
        let count = |conn: &mut rusqlite::Connection| Ok(conn.query_row("SELECT count(*) FROM touched", [], |r| r.get::<_, i64>(0))?);
        s.f.state.db.call(count).await.unwrap()
    };
    let (before, level) = (s.session().await, s.f.state.quotas.quota("gemini").map(|q| q["thinkingLevel"].clone()));
    let told = s.name("gemini").await.unwrap_err();
    assert!(told.starts_with("没有派工：“gemini”的职位“员工”") && told.contains(P7.1), "{told}");
    s.assert_nothing_began("refused").await;
    assert_eq!(touched().await, 0, "the session said for a while that somebody works");
    let after = s.session().await;
    assert_eq!((&after["planStatus"], &after["progress"]), (&before["planStatus"], &before["progress"]));
    assert_eq!(s.f.state.quotas.quota("gemini").map(|q| q["thinkingLevel"].clone()), level);
    let sid = s.f.session.clone();
    assert!(s.f.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap().is_empty(), "a task is left behind");
    let last = s.messages().await.pop().unwrap();
    assert_eq!((&last["type"], &last["senderName"], &last["content"]), (&json!("SYSTEM_EVENT"), &json!("组织架构"), &json!(told)));
    // Somebody else is let, and is at work.
    s.name("kimi").await.unwrap();
    assert!(touched().await > 0, "the trigger sees nothing");
    assert_eq!(s.f.state.orchestrator.registry().all().len(), 1);
    s.f.end().await;
}

// The user's own order is free of G1, the supervisor's is not; and a member nobody may name is one also when he leads
// the session (ruling Q9 names no exception).
#[tokio::test(flavor = "multi_thread")]
async fn a_mention_is_the_users_own_order() {
    let s = Started::new("entry-g1").await;
    let mut org = free(json!({}), &["claude", "gemini"]);
    org["rules"]["subtreeDispatch"] = json!(true);
    s.organize(org.clone()).await;
    let no = s.by_tool("gemini").await.unwrap_err();
    assert_eq!((no.code, s_of(&no.also("refusals").unwrap()[0], "rule")), (Some("ORG_ASSIGNMENT_REFUSED"), "G1"), "{}", no.message);
    s.name("gemini").await.unwrap();
    s.f.end().await;

    for (change, refused) in [(shut(P7), true), (json!({}), false)] {
        let s = Started::new("entry-lead").await;
        let mut org = free(change, &["claude"]);
        org["rules"]["subtreeDispatch"] = json!(true);
        s.organize(org).await;
        let begun = s.name("claude").await;
        assert_eq!(begun.is_err(), refused, "{begun:?}");
        if refused {
            assert!(begun.unwrap_err().contains("“claude”的职位“员工”不接受用 @ 直接派活"));
            s.assert_nothing_began("lead").await;
        }
        s.f.end().await;
    }
}

// The supervisor's tool: the code is there, also in the text, which is all a tool's answer has; and no run is.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervisors_tool_is_refused_before_anything_begins() {
    let s = Started::new("entry-tool").await;
    s.organize(free(shut(P8), &["gemini"])).await;
    let no = s.by_tool("gemini").await.unwrap_err();
    assert_eq!(no.code, Some("ORG_ASSIGNMENT_REFUSED"), "{}", no.message);
    assert!(no.message.contains(P8.1) && no.message.ends_with("（ORG_ASSIGNMENT_REFUSED）"), "{}", no.message);
    s.assert_nothing_began("refused").await;
    let sid = s.f.session.clone();
    assert!(s.f.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap().is_empty(), "a task is left behind");
    s.by_tool("qwen").await.unwrap();
    s.f.end().await;
}

// Whom the position keeps from taking over is named with the reason, on the card and at the click.
#[tokio::test(flavor = "multi_thread")]
async fn who_may_not_take_over_is_named_with_the_reason() {
    let s = Started::new("entry-over").await;
    s.organize(free(json!({}), &MEMBERS)).await;
    let id = misnamed(&s).await;
    s.uninstall("kimi");
    let offered =
        s.recovery(&id).await["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"]
            .clone();
    s.organize(free(shut(P9), &["qwen"])).await;
    let seen = s.recovery(&id).await["suggestion"].clone();
    assert_eq!(
        (ids(&seen["alternatives"], "id"), ids(&seen["refused"], "id")),
        (vec!["gemini".to_string()], vec!["qwen".into()]),
        "{seen}"
    );
    assert!(s_of(&seen["refused"][0], "message").contains(P9.1), "{seen}");
    let run = s.stored(&id).await;
    let click = async |shown: Value, key: &str| {
        let request = json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen", "shown": shown, "revision": run["revision"],
            "expectedSha": run["candidateSha"], "idempotencyKey": key });
        recovery_ops::confirm(&s.f.state, &s.f.session, &id, &request).await.unwrap_err()
    };
    let nobody = shown::reassign(&run, "direct", "qwen", &[]);
    for (shown, key) in [(offered, "k1"), (json!(nobody), "k2")] {
        let no = click(shown, key).await;
        assert_eq!((no.status, no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_ASSIGNMENT_REFUSED")), "{key}: {}", no.message);
        assert!(no.message.starts_with("没有改派。“qwen”的职位“员工”") && no.message.contains(P9.1), "{key}: {}", no.message);
    }
    // Closed between the look and the claim of the click: asked again in there.
    s.organize(free(json!({}), &["qwen"])).await;
    let shown =
        s.recovery(&id).await["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"]
            .clone();
    s.sql(
        "CREATE TRIGGER closes AFTER INSERT ON app_settings WHEN NEW.key LIKE 'recovery_claim:%'
           BEGIN UPDATE org_positions SET grants_json = json_set(grants_json, '$.recoveryPickable', json('false')); END;"
            .into(),
    )
    .await;
    let no = click(shown, "k3").await;
    assert_eq!((no.status, no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_ASSIGNMENT_REFUSED")), "k3: {}", no.message);
    assert!(no.message.starts_with("没有改派。") && no.message.contains(P9.1), "{}", no.message);
    s.sql("DROP TRIGGER closes;".into()).await;
    let after = s.stored(&id).await;
    assert_eq!((&after["lockedAgentIds"]["direct"], &after["taskWays"]["direct"]), (&json!("kimi"), &json!("named")));
    // Nobody left: said so, and nothing to click; a direct click still answers with ORG_ASSIGNMENT_REFUSED.
    s.organize(free(shut(P9), &MEMBERS)).await;
    let seen = s.recovery(&id).await;
    assert_eq!(seen["reason"], "能接手的成员都被职位挡住了，现在改派不了。原因列在下面。", "{seen}");
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("reassign")), "{seen}");
    let no = click(json!(nobody), "k4").await;
    assert_eq!((no.status, no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_ASSIGNMENT_REFUSED")), "k4: {}", no.message);
    assert!(no.message.starts_with("没有改派。") && no.message.contains(P9.1), "k4: {}", no.message);
    s.f.end().await;
}

// Ruling 1.4(c): who goes on in the place of somebody else takes over, whatever way the task came before (P9); from then
// on the record says so.
#[tokio::test(flavor = "multi_thread")]
async fn going_on_with_somebody_else_is_taking_over() {
    let s = Started::new("entry-other").await;
    s.organize(free(json!({}), &MEMBERS)).await;
    let id = s.left_alone("gemini").await;
    let closed = |limit: Value| free(limit, &["qwen", "kimi"]);
    s.organize(closed(shut(P9))).await;
    let seen = s.recovery(&id).await;
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    let why = s_of(&seen, "reason");
    assert!(why.starts_with("现在继续不了：“改 a”按组织架构不能派工。") && why.contains(P9.1), "{why}");
    let run_now = s.stored(&id).await;
    let req = json!({ "action": "resume", "shown": seen["shown"], "revision": run_now["revision"],
        "expectedSha": run_now["candidateSha"], "idempotencyKey": "k-resume-refused" });
    let no = recovery_ops::confirm(&s.f.state, &s.f.session, &id, &req).await.unwrap_err();
    assert_eq!((no.status, no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_ASSIGNMENT_REFUSED")), "{}", no.message);
    assert!(no.message.contains(P9.1), "{}", no.message);
    // That they take no part in automatic dispatch, which is how the task came, does not matter then.
    s.organize(closed(json!({ "autoDispatch": false }))).await;
    s.answer(&id, json!({ "action": "resume" })).await;
    let run = s.stored(&id).await;
    let who: Vec<_> = run["routes"]["a"].as_array().unwrap().iter().map(|e| s_of(e, "agentId")).collect();
    assert_eq!(who, ["qwen", "kimi", "claude"], "{run}");
    assert_eq!(run["taskWays"], json!({ "a": "recovery" }), "{run}");
    // Nor to whoever starts it: the task waits for a free member and is not refused.
    crate::orchestrator::dispatch::schedule(&s.f.state);
    let thread = s_of(&run["taskThreads"], "a").to_string();
    for _ in 0..20 {
        let id = thread.clone();
        let thread = s.f.state.db.call(move |conn| runs::get_thread(conn, &id)).await.unwrap().unwrap();
        assert_eq!(thread["status"], "PENDING", "{thread}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    s.f.end().await;
}

// Who had the task goes on as it came to him: P9 is not asked of him, P5 is.
#[tokio::test(flavor = "multi_thread")]
async fn going_on_with_the_same_member_is_asked_as_before() {
    for (limit, goes_on) in [(shut(P9), true), (json!({ "autoDispatch": false }), false)] {
        let s = Started::new("entry-same").await;
        s.organize(free(json!({}), &MEMBERS)).await;
        let id = s.left_alone("gemini").await;
        s.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == "gemini").for_each(|c| c["installed"] = json!(true));
        // The others may not take over in any case.
        let mut org = free(shut(P9), &MEMBERS);
        org["positions"].as_array_mut().unwrap().push(free(limit.clone(), &[])["positions"][0].clone());
        org["positions"][1]["id"] = json!("pos_0000000000000002");
        org["positions"][1]["name"] = json!("顾问");
        org["members"][0]["positionId"] = json!("pos_0000000000000002");
        s.organize(org).await;
        let seen = s.recovery(&id).await;
        assert_eq!(seen["actions"].as_array().unwrap().contains(&json!("resume")), goes_on, "{limit}: {seen}");
        if goes_on {
            s.answer(&id, json!({ "action": "resume" })).await;
            let run = s.stored(&id).await;
            // The supervisor, whom no position holds, is there for when nobody else is.
            let who: Vec<_> = run["routes"]["a"].as_array().unwrap().iter().map(|e| s_of(e, "agentId")).collect();
            assert_eq!(who, ["gemini", "claude"], "{run}");
            assert_eq!(run["taskWays"], json!({ "a": "auto" }), "{run}");
        } else {
            assert!(s_of(&seen, "reason").contains("只接指名派给他的任务"), "{seen}");
        }
        s.f.end().await;
    }
}

// The member the user named does it or nobody: closed, the run does not go on, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_goes_on_for_a_named_member_who_may_not() {
    let s = Started::new("entry-named").await;
    s.organize(free(json!({}), &MEMBERS)).await;
    let id = misnamed(&s).await;
    s.restart(&id).await;
    s.organize(free(json!({ "roles": ["docs"] }), &["kimi"])).await;
    let seen = s.recovery(&id).await;
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    let why = s_of(&seen, "reason");
    assert!(why.starts_with("现在继续不了：“改 direct”按组织架构不能派工。“kimi”的职位“员工”不允许接这类任务"), "{why}");
    s.f.end().await;
}

// While nothing is enforced, positions that would close every way in change not a byte of what is shown or kept.
#[tokio::test(flavor = "multi_thread")]
async fn while_nothing_is_enforced_every_way_in_is_what_it_was() {
    let mut off = free(
        json!({ "canWrite": false, "roles": [], "autoDispatch": false, "advisable": false, "mentionable": false,
        "mcpDispatchable": false, "recoveryPickable": false, "maxTasksPerRun": 1 }),
        &["claude", "gemini", "qwen", "kimi"],
    );
    off["enforced"] = json!(false);
    off["rules"]["subtreeDispatch"] = json!(true);
    let s = Started::new("entry-off").await;
    s.waiting().await;
    let shown = async || {
        let context = teams::context(&s.f.state, &s.f.session, "p").await.unwrap();
        let team = teams::team_shown(&context, &template("kimi")).unwrap();
        [s.advice().await.to_string(), teams::catalog(&context).to_string(), team.to_string()]
    };
    let was = shown().await;
    s.organize(off.clone()).await;
    assert_eq!(shown().await, was);
    s.f.end().await;

    // The card of a run cut off, whose member is gone, and what a click on it keeps.
    let mut kept: Vec<[String; 3]> = vec![];
    for organized in [false, true] {
        let s = Started::new("entry-off-run").await;
        if organized {
            s.organize(off.clone()).await;
        }
        let id = s.left_alone("qwen").await;
        let seen = s.recovery(&id).await;
        assert!(seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
        s.answer(&id, json!({ "action": "resume" })).await;
        let run = s.stored(&id).await;
        assert_eq!(run["taskWays"], json!({ "a": "auto" }), "{run}");
        kept.push([seen["tasks"].to_string(), seen["reason"].to_string(), run["routes"].to_string()]);
        s.f.end().await;
    }
    assert_eq!(kept[0], kept[1]);
}

// When the stored organization cannot be read, resuming a run answers with the same HTTP status and code as plan approval
// (ORG_UNREADABLE, not ORG_ASSIGNMENT_REFUSED), tells the truth on the preview, and rolls back its transaction.
#[tokio::test(flavor = "multi_thread")]
async fn recovery_resume_tells_unreadable_org_like_plan_approval() {
    let s = Started::new("entry-unread-resume").await;
    s.organize(free(json!({}), &MEMBERS)).await;
    let id = s.left_alone("gemini").await;
    let plan_no = {
        let p = Started::new("entry-unread-plan-resume").await;
        p.organize(free(json!({}), &MEMBERS)).await;
        p.waiting().await;
        p.sql("UPDATE org_positions SET grants_json = '{}';".into()).await;
        let mut req = json!({ "planId": "p", "messageId": "msg_p", "revisionCount": 0 });
        req["shown"] = shown::plan_card(&p.f.state, &p.f.session, "p", Some("msg_p"), &req).await.unwrap()["digest"].clone();
        let no = approve::approve(&p.f.state, &p.f.session, &req).await.unwrap_err().answer();
        p.f.end().await;
        no
    };
    assert_eq!((plan_no.status, plan_no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_UNREADABLE")), "{}", plan_no.message);

    let claims = async || {
        s.f.state
            .db
            .call(|conn| {
                Ok(conn.query_row("SELECT count(*) FROM app_settings WHERE key LIKE 'recovery_claim:%'", [], |r| r.get::<_, i64>(0))?)
            })
            .await
            .unwrap()
    };

    // Pre-check path in carry_out: org is already unreadable when inspect runs.
    let saved: String =
        s.f.state.db.call(|conn| Ok(conn.query_row("SELECT grants_json FROM org_positions LIMIT 1", [], |r| r.get(0))?)).await.unwrap();
    s.sql("UPDATE org_positions SET grants_json = '{}';".into()).await;
    let seen = s.recovery(&id).await;
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    let why = s_of(&seen, "reason");
    assert!(why.contains("组织架构的数据读不出来"), "{why}");
    assert!(!why.contains("按组织架构不能派工") && !why.contains("被职位挡住"), "{why}");
    let before = s.stored(&id).await;
    let req = json!({ "action": "resume", "shown": seen["shown"], "revision": before["revision"],
        "expectedSha": before["candidateSha"], "idempotencyKey": "k-unread-resume-pre" });
    let no = recovery_ops::confirm(&s.f.state, &s.f.session, &id, &req).await.unwrap_err();
    assert_eq!((no.status, no.code), (plan_no.status, plan_no.code), "pre-check: {}", no.message);
    assert_eq!((claims().await, s.stored(&id).await), (0, before));

    // In-transaction path in agreed_routes: org breaks after inspect, inside the claim transaction, and rolls back.
    s.f.state
        .db
        .call(move |conn| {
            conn.execute("UPDATE org_positions SET grants_json = ?1", [&saved])?;
            Ok(())
        })
        .await
        .unwrap();
    let seen = s.recovery(&id).await;
    assert!(seen["actions"].as_array().unwrap().contains(&json!("resume")), "{seen}");
    let before = s.stored(&id).await;
    s.sql(
        "CREATE TRIGGER breaks AFTER INSERT ON app_settings WHEN NEW.key LIKE 'recovery_claim:%'
           BEGIN UPDATE org_positions SET grants_json = '{}'; END;"
            .into(),
    )
    .await;
    let req = json!({ "action": "resume", "shown": seen["shown"], "revision": before["revision"],
        "expectedSha": before["candidateSha"], "idempotencyKey": "k-unread-resume-tx" });
    let no = recovery_ops::confirm(&s.f.state, &s.f.session, &id, &req).await.unwrap_err();
    assert_eq!((no.status, no.code), (plan_no.status, plan_no.code), "in-tx: {}", no.message);
    s.sql("DROP TRIGGER breaks;".into()).await;
    assert_eq!((claims().await, s.stored(&id).await), (0, before));
    s.f.end().await;
}

// When the stored organization cannot be read, reassigning a task answers with the same HTTP status and code as plan approval
// (ORG_UNREADABLE, not ORG_ASSIGNMENT_REFUSED), tells the truth on the preview, and rolls back its transaction.
#[tokio::test(flavor = "multi_thread")]
async fn recovery_reassign_tells_unreadable_org_like_plan_approval() {
    let s = Started::new("entry-unread-reassign").await;
    s.organize(free(json!({}), &MEMBERS)).await;
    let id = misnamed(&s).await;
    s.uninstall("kimi");
    let offered =
        s.recovery(&id).await["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"]
            .clone();
    let plan_no = {
        let p = Started::new("entry-unread-plan-reassign").await;
        p.organize(free(json!({}), &MEMBERS)).await;
        p.waiting().await;
        p.sql("UPDATE org_positions SET grants_json = '{}';".into()).await;
        let mut req = json!({ "planId": "p", "messageId": "msg_p", "revisionCount": 0 });
        req["shown"] = shown::plan_card(&p.f.state, &p.f.session, "p", Some("msg_p"), &req).await.unwrap()["digest"].clone();
        let no = approve::approve(&p.f.state, &p.f.session, &req).await.unwrap_err().answer();
        p.f.end().await;
        no
    };
    assert_eq!((plan_no.status, plan_no.code), (axum::http::StatusCode::CONFLICT, Some("ORG_UNREADABLE")), "{}", plan_no.message);

    let claims = async || {
        s.f.state
            .db
            .call(|conn| {
                Ok(conn.query_row("SELECT count(*) FROM app_settings WHERE key LIKE 'recovery_claim:%'", [], |r| r.get::<_, i64>(0))?)
            })
            .await
            .unwrap()
    };

    // Pre-check path in carry_out: org is already unreadable when inspect runs.
    let saved: String =
        s.f.state.db.call(|conn| Ok(conn.query_row("SELECT grants_json FROM org_positions LIMIT 1", [], |r| r.get(0))?)).await.unwrap();
    s.sql("UPDATE org_positions SET grants_json = '{}';".into()).await;
    let seen = s.recovery(&id).await;
    assert!(!seen["actions"].as_array().unwrap().contains(&json!("reassign")), "{seen}");
    assert!(seen["suggestion"]["alternatives"].as_array().unwrap().is_empty(), "{seen}");
    assert!(seen["suggestion"].get("refused").is_none(), "{seen}");
    let why = s_of(&seen, "reason");
    assert!(why.contains("组织架构的数据读不出来"), "{why}");
    assert!(!why.contains("被职位挡住") && !why.contains("按组织架构不能派工"), "{why}");
    let before = s.stored(&id).await;
    let click = async |run: &Value, shown: Value, key: &str| {
        let req = json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen", "shown": shown,
            "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": key });
        recovery_ops::confirm(&s.f.state, &s.f.session, &id, &req).await.unwrap_err()
    };
    let no = click(&before, offered.clone(), "k-unread-reassign-pre").await;
    assert_eq!((no.status, no.code), (plan_no.status, plan_no.code), "pre-check: {}", no.message);
    assert_eq!((claims().await, s.stored(&id).await), (0, before));

    // In-transaction path in agreed_routes: org breaks after inspect, inside the claim transaction, and rolls back.
    s.f.state
        .db
        .call(move |conn| {
            conn.execute("UPDATE org_positions SET grants_json = ?1", [&saved])?;
            Ok(())
        })
        .await
        .unwrap();
    let shown =
        s.recovery(&id).await["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"]
            .clone();
    let before = s.stored(&id).await;
    s.sql(
        "CREATE TRIGGER breaks AFTER INSERT ON app_settings WHEN NEW.key LIKE 'recovery_claim:%'
           BEGIN UPDATE org_positions SET grants_json = '{}'; END;"
            .into(),
    )
    .await;
    let no = click(&before, shown, "k-unread-reassign-tx").await;
    assert_eq!((no.status, no.code), (plan_no.status, plan_no.code), "in-tx: {}", no.message);
    s.sql("DROP TRIGGER breaks;".into()).await;
    let after = s.stored(&id).await;
    assert_eq!((claims().await, &after["lockedAgentIds"]["direct"], &after["taskWays"]["direct"]), (0, &json!("kimi"), &json!("named")));
    s.f.end().await;
}
