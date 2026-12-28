//! P14 and P15: what a position allows of the skills and MCP tools a project granted, at every place that
//! hands a skill to somebody and at the call of a tool. The project's grant comes first, nothing changes
//! while nothing is enforced, and what cannot be read allows nothing.

use serde_json::{Value, json};

use super::complexity::Level;
use super::plan_gate_fixture_tests::{GOAL, Office, answer, plan};
use super::plan_gate_tests::{draft, drafting};
use super::skill_use::member_skills;
use super::worker_prompt::{Inputs, build};
use super::{plans, plugins, runs};
use crate::mcp::tools;
use crate::org;
use crate::org::effective::{Applied, stamp};
use crate::org::unreadable_tests::{fail_reading, fail_with, read_again};

const READER: &str = "get_project_blueprint";
const FINDER: &str = "match_and_load_skill";

/// Two skills that everybody is given beforehand, both granted, and two granted tools.
async fn office(supervisor: &str, replies: Vec<crate::net::stub::Reply>) -> Office {
    let o = Office::new(supervisor, replies).await;
    for name in ["alpha", "beta"] {
        let text = format!("---\nname: {name}\nprerequisite: true\n---\n规矩 {name}\n");
        std::fs::write(o.state.data_dir.join("skills").join(format!("{name}.md")), text).unwrap();
    }
    for item in [key("alpha"), key("beta"), format!("mcp:{READER}"), format!("mcp:{FINDER}")] {
        grant(&o, &item, true).await;
    }
    o
}

fn key(name: &str) -> String {
    format!("skill:global:{}", crate::skills::skill_id(&format!("{name}.md")))
}

/// The user's own switch for the project.
async fn grant(o: &Office, id: &str, enabled: bool) {
    let (sid, id, skills) = (o.session.clone(), id.to_string(), o.state.skills.list(None));
    let change = o.state.db.call(move |conn| {
        let catalog = plugins::catalog(conn, &sid, &skills)?.unwrap();
        let item = catalog["items"].as_array().unwrap().iter().find(|i| i["id"] == id.as_str()).unwrap().clone();
        plugins::change(conn, &sid, &json!({"id": id, "enabled": enabled, "revision": item["revision"], "confirmed": true}), &skills)
    });
    change.await.unwrap();
}

/// Everybody of `members` holds one position with everything allowed but `change`.
async fn organize(o: &Office, enforced: bool, members: &[&str], change: Value) {
    let mut grants = json!({ "canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
        "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null });
    grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    let members: Vec<Value> = members
        .iter()
        .map(|id| json!({ "agentId": id, "positionId": "pos.staff", "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {} }))
        .collect();
    let draft = json!({ "enforced": enforced, "rules": { "subtreeDispatch": false, "reviewerOutranks": false }, "departments": [], "members": members,
        "positions": [{ "id": "pos.staff", "name": "员工", "rank": 5, "badge": "teal", "grants": grants, "payMultiplierPct": 100, "sortOrder": 0,
            "duties": { "summary": "职责", "items": [], "focusRoles": [], "tags": [] } }] });
    let draft: org::model::Draft = serde_json::from_value(draft).unwrap();
    let store = o.state.db.call(move |conn| {
        let revision = org::store::load(conn)?.revision;
        assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
        Ok(())
    });
    store.await.unwrap();
}

async fn sql(o: &Office, sql: &'static str) {
    o.state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap();
}

async fn folder(o: &Office) -> String {
    o.session().await["workspacePath"].as_str().unwrap().to_string()
}

/// The names of the skills `agent` may use now, or in `run`.
async fn usable(o: &Office, agent: &str, run: Option<&str>) -> Vec<String> {
    let skills = member_skills(&o.state, &folder(o).await, agent, run.map(str::to_string)).await;
    let mut names: Vec<String> = skills.into_iter().filter(|s| s.enabled).map(|s| s.name).collect();
    names.sort_unstable();
    names
}

/// A stored run that began under the organization of now.
async fn begin(o: &Office, id: &'static str) {
    let sid = o.session.clone();
    let save = o.state.db.call(move |conn| {
        let mut run = serde_json::Map::from_iter([("sessionId".to_string(), json!(sid)), ("phase".into(), json!("RUNNING"))]);
        stamp(&mut run, Applied::now(conn)?.company());
        runs::save_run(conn, id, &Value::Object(run))
    });
    save.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_position_narrows_the_skills_the_project_granted() {
    let o = office("claude", vec![answer("好")]).await;
    let only = json!({ "skills": [key("alpha")] });
    organize(&o, false, &["codex"], only.clone()).await;
    assert_eq!(usable(&o, "codex", None).await, ["alpha", "beta"], "nothing is enforced");
    organize(&o, true, &["codex"], only.clone()).await;
    assert_eq!(usable(&o, "codex", None).await, ["alpha"]);
    assert_eq!(usable(&o, "Codex", None).await, ["alpha"], "as the session may name a member");
    assert_eq!(usable(&o, "gemini", None).await, ["alpha", "beta"], "without a position");
    // The user took it back: the position does not bring it back, and what it does not name stays away.
    grant(&o, &key("alpha"), false).await;
    assert_eq!(usable(&o, "codex", None).await, Vec::<String>::new());
    assert_eq!(usable(&o, "gemini", None).await, ["beta"]);
    grant(&o, &key("alpha"), true).await;
    organize(&o, true, &["codex"], json!({})).await;
    assert_eq!(usable(&o, "codex", None).await, ["alpha", "beta"], "no list, no limit");
    organize(&o, true, &["codex"], json!({ "skills": [] })).await;
    assert_eq!(usable(&o, "codex", None).await, Vec::<String>::new(), "an empty list is nothing at all");

    // A list nobody can read is no permission.
    for damaged in [
        "UPDATE org_positions SET grants_json = json_set(grants_json, '$.skills', 'all')",
        "UPDATE org_positions SET grants_json = json_set(grants_json, '$.skills', json('{}'))",
        "UPDATE org_positions SET grants_json = json_set(grants_json, '$.skills', json('[1]'))",
    ] {
        sql(&o, damaged).await;
        assert_eq!(usable(&o, "codex", None).await, Vec::<String>::new(), "{damaged}");
    }
    sql(&o, "UPDATE org_settings SET enforced = 0").await;
    assert_eq!(usable(&o, "codex", None).await, ["alpha", "beta"], "switched off, it is not even read");
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_at_work_is_held_to_the_skills_its_run_began_with() {
    let o = office("claude", vec![answer("好")]).await;
    organize(&o, true, &["codex"], json!({ "skills": [key("alpha")] })).await;
    begin(&o, "run_1").await;
    assert_eq!(usable(&o, "codex", Some("run_1")).await, ["alpha"]);
    organize(&o, true, &["codex"], json!({})).await;
    assert_eq!(usable(&o, "codex", Some("run_1")).await, ["alpha"], "loosened since, and not for this run");
    organize(&o, true, &["codex"], json!({ "skills": [key("beta")] })).await;
    assert_eq!(usable(&o, "codex", Some("run_1")).await, Vec::<String>::new(), "tightened since");
    assert_eq!(usable(&o, "codex", Some("run_none")).await, Vec::<String>::new(), "a run nobody can look up");

    // The worker's prompt itself, by the run its thread belongs to.
    organize(&o, true, &["codex"], json!({})).await;
    let thread =
        json!({"id": "t-1", "sessionId": o.session, "agentId": "codex", "title": "写入", "executionSpec": "做", "targetFiles": []});
    let folder = folder(&o).await;
    let hint = async || {
        let inputs = Inputs {
            thread: &thread,
            level: Level::High,
            workspace: &folder,
            skill_folder: &folder,
            goal: "做",
            prerequisites_disabled: false,
        };
        build(&o.state, inputs).await.prerequisite_hint
    };
    assert_eq!(hint().await, "", "its run is not known");
    o.state.orchestrator.registry().bind_thread("t-1", "run_1");
    let told = hint().await;
    assert!(told.contains("规矩 alpha") && !told.contains("beta"), "{told}");
    sql(&o, "UPDATE org_settings SET enforced = 0").await;
    let told = hint().await;
    assert!(told.contains("规矩 alpha") && told.contains("规矩 beta"), "{told}");
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_skill_is_refused_with_the_position_that_does_not_have_it() {
    let refused = |name: &str, skill: &str| format!("“{name}”的职位“员工”不允许用技能“{skill}”。可以在“设置 → 团队 → 组织架构”里改。");
    let o = office("claude", vec![answer("好")]).await;
    organize(&o, true, &["claude", "codex"], json!({ "skills": [key("alpha")] })).await;
    assert_eq!(o.say(&format!("/skill:beta {GOAL}")).await, Err(refused("克劳德", "beta")));
    assert_eq!(o.say("@codex /skill:beta 修一下").await, Err(refused("小码", "beta")));
    grant(&o, &key("beta"), false).await;
    let plain = Err("技能不可用，已停止本次点名。".to_string());
    assert_eq!(o.say(&format!("/skill:beta {GOAL}")).await, plain, "the project's grant is what is missing");
    assert_eq!(o.say("@codex /skill:beta 修一下").await, plain);
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_is_made_with_the_skills_of_who_leads_and_revised_with_them() {
    let o = office("api_boss", vec![plan("codex"), plan("codex")]).await;
    organize(&o, true, &["api_boss"], json!({ "skills": [key("alpha")] })).await;
    assert_eq!(o.say(GOAL).await, Ok(()));
    let card = o.cards().await.pop().unwrap();
    assert_eq!(card["planPayload"]["prerequisiteSkills"], json!(["alpha"]));
    let (status, body) = o.revise(&card).await;
    assert_eq!(status, 200, "{body}");
    let asked = o.asked();
    assert_eq!(asked.len(), 2);
    for request in asked {
        assert!(request.contains("规矩 alpha") && !request.contains("规矩 beta"), "{request}");
    }
    o.end().await;
}

// Whoever plans in the supervisor's place reads the same skills.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_routed_to_who_may_not_use_the_skills_of_the_plan() {
    let o = office("codex", vec![answer("好")]).await;
    let agent =
        |id: &str, model: &str| json!({"id": id, "name": id, "kind": "cli", "displayName": id, "installed": true, "modelId": model});
    let agents = [agent("claude", "x-ultra"), agent("codex", "x-small")];
    organize(&o, true, &["claude"], json!({ "skills": [key("alpha")] })).await;
    for (skills, planner) in [(vec![], "claude"), (vec![key("alpha")], "claude"), (vec![key("alpha"), key("beta")], "codex")] {
        let routes = plans::routing_for(&o.state, &o.session, "codex", &agents, Level::High, None, &skills).await.unwrap();
        assert_eq!(routes.supervisor_route.unwrap()["agentId"], planner, "{skills:?}");
    }
    o.end().await;
}

/// How often the tool was turned away, and how often it ran.
async fn counted(o: &Office, tool: &str) -> (i64, i64) {
    let (sid, id) = (o.session.clone(), format!("mcp:{tool}"));
    let catalog = o.state.db.call(move |conn| plugins::catalog(conn, &sid, &[])).await.unwrap().unwrap();
    let item = catalog["items"].as_array().unwrap().iter().find(|i| i["id"] == id.as_str()).unwrap();
    (item["denied"].as_i64().unwrap(), item["calls"].as_i64().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_needs_the_project_and_then_the_position_of_who_leads() {
    const PROJECT: &str = "MCP 工具未获本项目授权或目标不属于当前会话";
    // Named as the user typed it.
    let o = office("Claude", vec![answer("好")]).await;
    let call = async |tool: &str| tools::call(&o.state, tool, json!({"session_id": o.session})).await.map(drop).map_err(|e| e.message);
    let refused = |tool: &str| Err(format!("“克劳德”的职位“员工”不允许用工具 {tool}。可以在“设置 → 团队 → 组织架构”里改。"));
    let only = json!({ "mcpTools": [FINDER, "find_symbol"] });
    organize(&o, false, &["claude"], only.clone()).await;
    assert_eq!(call(READER).await, Ok(()), "nothing is enforced");
    organize(&o, true, &["claude"], only).await;
    assert_eq!(call(READER).await, refused(READER));
    assert_eq!(counted(&o, READER).await, (1, 1), "turned away before it ran, and counted as that");
    assert_eq!(call(FINDER).await, Ok(()));
    assert_eq!(call("find_symbol").await, Err(PROJECT.into()), "a position grants nothing");
    grant(&o, &format!("mcp:{FINDER}"), false).await;
    assert_eq!(call(FINDER).await, Err(PROJECT.into()), "what the user took back stays away");
    organize(&o, true, &["claude"], json!({ "mcpTools": [] })).await;
    assert_eq!(call(READER).await, refused(READER));
    organize(&o, true, &["claude"], json!({})).await;
    assert_eq!(call(READER).await, Ok(()));
    organize(&o, true, &["codex"], json!({ "mcpTools": [] })).await;
    assert_eq!(call(READER).await, Ok(()), "somebody else's position");

    sql(&o, "UPDATE org_positions SET grants_json = json_set(grants_json, '$.mcpTools', 'all')").await;
    let (denied, calls) = counted(&o, READER).await;
    let unread = call(READER).await.unwrap_err();
    assert!(unread.contains("读不出来") && unread.contains("没有调用"), "{unread}");
    assert_eq!(counted(&o, READER).await, (denied + 1, calls));
    o.end().await;
}

// R9-R5: a database that is busy is no broken one: the member is told to ask again, not that something is wrong.
// A disk that goes on failing is.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_that_could_not_be_checked_says_whether_asking_again_helps() {
    let o = office("claude", vec![answer("好")]).await;
    let call = async || tools::call(&o.state, READER, json!({"session_id": o.session})).await.map(drop).map_err(|e| e.message);
    organize(&o, true, &["claude"], json!({})).await;
    o.state
        .db
        .call(|conn| {
            fail_reading(conn, "org_departments", rusqlite::ffi::SQLITE_BUSY);
            Ok(())
        })
        .await
        .unwrap();
    for _ in 0..5 {
        let busy = call().await.unwrap_err();
        assert!(
            busy.contains("现在忙") && busy.contains("没有调用") && busy.contains("过一会儿再试") && !busy.contains("读不出来"),
            "{busy}"
        );
    }
    o.state
        .db
        .call(|conn| {
            fail_with(conn, rusqlite::ffi::SQLITE_IOERR);
            Ok(())
        })
        .await
        .unwrap();
    let told = [call().await.unwrap_err(), call().await.unwrap_err(), call().await.unwrap_err()];
    assert_eq!(told.map(|why| why.contains("读不出来")), [false, false, true]);
    o.state
        .db
        .call(|conn| {
            read_again(conn, "org_departments");
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(call().await, Ok(()));
    o.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_skill_tool_hands_out_what_the_position_allows() {
    let o = office("claude", vec![answer("好")]).await;
    let ask = async |name: &str| {
        let args = json!({"session_id": o.session, "task_description": "x", "explicit_skill_name": name});
        let got = tools::call(&o.state, FINDER, args).await.unwrap();
        serde_json::from_str::<Value>(got["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let before =
        |got: &Value| got["prerequisites"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let got = ask("beta").await;
    assert_eq!((&got["matched"], before(&got).len()), (&json!(true), 2));
    organize(&o, true, &["claude"], json!({ "skills": [key("alpha")] })).await;
    let got = ask("beta").await;
    assert_eq!((&got["matched"], before(&got)), (&json!(false), vec!["alpha".to_string()]));
    assert_eq!(ask("alpha").await["matched"], json!(true));
    o.end().await;
}

/// Damages every stored position as an edit by hand can.
const SPOIL: &str = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json))";

// R9-R: whatever keeps a mention from beginning, the session is as it was before, and the reason is the true one.
#[tokio::test(flavor = "multi_thread")]
async fn a_mention_that_does_not_begin_leaves_the_session_as_it_was() {
    let o = office("claude", vec![answer("好")]).await;
    organize(&o, true, &["claude", "codex"], json!({ "skills": [key("alpha")] })).await;
    let unread = org::unreadable::REFUSED;
    let refused = async |say: &str, why: &str| {
        let before = o.session().await;
        let told = o.say(say).await.unwrap_err();
        assert!(told.contains(why), "{say}: {told}");
        let after = o.session().await;
        assert_eq!((&after["planStatus"], &after["progress"]), (&before["planStatus"], &before["progress"]), "{say}");
        assert_ne!(after["planStatus"], "EXECUTING", "{say}");
        assert_eq!(o.state.orchestrator.registry().all().len(), 0, "{say}");
    };
    refused("@codex /skill:没有这个 修一下", "技能不可用，已停止本次点名。").await;
    refused("@codex /skill:beta 修一下", "不允许用技能“beta”").await;
    let lose = "PRAGMA foreign_keys = OFF; UPDATE org_members SET position_id = 'gone' WHERE agent_id = 'codex'; PRAGMA foreign_keys = ON;";
    o.state.db.call(move |conn| Ok(conn.execute_batch(lose)?)).await.unwrap();
    refused("@codex 修一下", "这一轮没有开始：“小码”的职位在组织架构里找不到了").await;
    sql(&o, SPOIL).await;
    refused("@codex 修一下", unread).await;
    refused("@codex /skill:alpha 修一下", &format!("没有用技能“alpha”，这次点名没有开始。{unread}")).await;
    o.end().await;
}

// R9-R: the prompt holds the skills chosen for the supervisor. Claude gets it in his place only when its own
// position allows each of them, and also when the supervisor's service has failed.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_stands_in_to_plan_with_skills_he_may_not_use() {
    const FAILED: &str = "Claude CLI 启动失败";
    const BARRED: &str = "“克劳德”的职位“员工”不允许用技能“beta”。";
    for supervisor in ["codex", "api_boss"] {
        for (skills, barred) in [(vec![key("alpha")], true), (vec![key("alpha"), key("beta")], false)] {
            let o = office(supervisor, vec![answer("这不是方案"), answer("这不是方案"), answer("这不是方案")]).await;
            organize(&o, true, &["claude"], json!({ "skills": skills })).await;
            o.say(GOAL).await.unwrap();
            let card = o.cards().await.pop().unwrap();
            let why = card["planPayload"]["planningDiagnostics"].to_string();
            assert_eq!((why.contains(BARRED), why.contains(FAILED)), (barred, !barred), "{supervisor}: {why}");
            o.end().await;
        }
    }
}

// R9-R5: the same for who plans in his own right: Claude chosen for the planning while somebody else leads, and
// Claude leading. Wherever the prompt's skills came from, one its position does not have keeps the prompt from it.
#[tokio::test(flavor = "multi_thread")]
async fn claude_gets_no_planning_prompt_with_a_skill_its_position_does_not_have() {
    const FAILED: &str = "Claude CLI 启动失败";
    const BARRED: &str = "“克劳德”的职位“员工”不允许用技能“beta”。";
    let o = office("codex", vec![answer("好")]).await;
    organize(&o, true, &["claude"], json!({ "skills": [key("alpha")] })).await;
    let org = o.state.db.call(|conn| Applied::now(conn)).await.unwrap();
    let agents = o.state.agents(None).await.unwrap();
    let skill = |name: &str| o.state.skills.list(None).into_iter().find(|s| s.name == name).unwrap();
    for (supervisor, route) in [("codex", Some(json!({ "targetKind": "cli", "agentId": "claude" }))), ("claude", None)] {
        for (named, prerequisites, barred) in [
            (None, vec!["alpha"], false),
            (None, vec!["alpha", "beta"], true),
            (Some("alpha"), vec![], false),
            (Some("beta"), vec!["alpha"], true),
        ] {
            let mut input = drafting(&agents, supervisor, GOAL);
            input.supervisor_route = route.clone();
            input.skill = named.map(skill);
            input.prerequisites = prerequisites.iter().map(|name| skill(name)).collect();
            let planned = draft(&input, &org).await.unwrap();
            let why = planned.diagnostics.join("\n");
            assert_eq!((why.contains(BARRED), why.contains(FAILED)), (barred, !barred), "{supervisor} {named:?} {prerequisites:?}: {why}");
        }
    }
    o.end().await;
}

// R9-R: a revised card names a skill only if it was read for it; with nothing enforced it keeps the old name.
#[tokio::test(flavor = "multi_thread")]
async fn a_revised_card_names_no_skill_that_was_not_read() {
    for (enforced, named) in [(true, Value::Null), (false, json!("beta"))] {
        let o = office("api_boss", vec![plan("codex"), plan("codex")]).await;
        o.say(&format!("/skill:beta {GOAL}")).await.unwrap();
        let card = o.cards().await.pop().unwrap();
        assert_eq!(card["planPayload"]["skillName"], "beta");
        organize(&o, enforced, &["api_boss"], json!({ "skills": [key("alpha")] })).await;
        grant(&o, &key("beta"), false).await;
        let (status, body) = o.revise(&card).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(o.cards().await.pop().unwrap()["planPayload"]["skillName"], named, "{enforced}");
        o.end().await;
    }
}

// R9-R: the record of what a member was sent lists the skills its position left it, and one who gets none because
// nobody can read the rules is told of in the log.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_sent_and_what_could_not_be_checked_is_written_down() {
    let o = office("claude", vec![answer("好")]).await;
    organize(&o, true, &["codex"], json!({ "skills": [key("alpha")] })).await;
    begin(&o, "run_1").await;
    o.state.orchestrator.registry().bind_thread("t-1", "run_1");
    let thread = json!({"id": "t-1", "sessionId": o.session, "agentId": "codex", "title": "写入"});
    let shown = json!({"targetKind": "cli", "agentId": "codex", "modelId": "m"});
    let job = super::worker::Job {
        thread_id: "t-1".into(),
        task: json!({"id": "a"}),
        agent: json!({"id": "codex", "displayName": "小码"}),
        pinned: super::lineup::Pinned::for_test(shown),
        base: String::new(),
        level: Level::High,
    };
    let folder = folder(&o).await;
    let input = super::worker::PromptInput {
        blocks: super::worker_prompt::Blocks {
            prerequisite_hint: String::new(),
            blueprint: String::new(),
            delivery_hint: String::new(),
            memory: String::new(),
            context: String::new(),
            attachments: String::new(),
            duty: String::new(),
            persona: String::new(),
        },
        revision: false,
        workspace: folder.clone(),
        prerequisites_disabled: false,
    };
    super::usage::dispatched(&o.state, &job, &thread, "做", None, &input).await;
    let sid = o.session.clone();
    let sent = o.state.db.call(move |conn| crate::repo::list_dispatch_transcripts(conn, 5, Some(&sid))).await.unwrap();
    assert_eq!((sent.len(), &sent[0]["prerequisiteSkills"]), (1, &json!(["alpha"])));

    let logged = || crate::logging::taken_for_test().iter().filter(|l| l.to_string().contains("核对不了职位能用哪些技能")).count();
    logged();
    assert_eq!((usable(&o, "codex", None).await.len(), logged()), (1, 0));
    sql(&o, SPOIL).await;
    assert_eq!((usable(&o, "codex", None).await.len(), logged()), (0, 1));
    o.end().await;
}
