//! What a run's record says of the organization (R3b), read back from the database after a real start:
//! how each task came to its member, and the organization the run began under. Written, never decided
//! by. The runs work in a real Git repository; its places are taken, so every task stays pending and no
//! process starts.
//!
//! `org_stamp_baseline.json` holds the records of the same starts as the kernel wrote them at 6e87c9b3,
//! before R3b: this file's `Started::text` run there, once per start.

use serde_json::{Value, json};

use super::budget::Planned;
use super::complexity::{Assessment, Level};
use super::dispatch::{DispatchOptions, dispatch};
use super::local_run_tests::{Fixture, git_repo};
use super::managed::{self, SlotGuard};
use super::plan_json::Draft;
use super::plans::{Proposal, Routing, UserRequest, propose};
use super::recovery_matrix_tests::last_look::{DRAFT_IN_CANDIDATE, DRAFT_IN_PROJECT};
use super::{approve, chat, delivery, finish, intent, mention, plan_revise, plugins, recovery, recovery_ops, runs, shown, store, teams};
use crate::git_version::pretend;
use crate::mcp::tools;
use crate::org;
use crate::repo;
use crate::util::TestDir;

/// A task of a plan; each has a folder of its own, so none waits for another.
fn task(id: &str, member: &str) -> Value {
    json!({ "id": id, "agentId": member, "agentName": member, "title": format!("改 {id}"), "role": "implement",
            "executionSpec": format!("改 {id}/a.txt"), "targetFiles": [format!("{id}/a.txt")], "writeScope": [id],
            "dependsOn": [], "acceptanceCriteria": ["改好"] })
}

fn three() -> Vec<Value> {
    vec![task("a", "gemini"), task("b", "gemini"), task("c", "qwen")]
}

struct Started {
    f: Fixture,
    repo: TestDir,
    _full: Vec<SlotGuard>,
}

/// Every way a run starts.
#[derive(Clone, Copy, Debug)]
enum Start {
    Approved,
    Edited,
    Team,
    Advice,
    Unasked,
    Mention,
    Mcp,
}

impl Started {
    async fn new(label: &str) -> Started {
        let f = Fixture::new(label).await;
        let repo = git_repo(&format!("{label}-repo")).await;
        let member =
            |id: &str| json!({ "id": id, "name": id, "displayName": id, "installed": true, "executablePath": format!("/fixture/{id}") });
        *f.state.cli_store.write().unwrap() = ["claude", "gemini", "qwen", "kimi"].map(member).to_vec();
        let facts = managed::approval_workspace(&repo.to_string_lossy()).await.unwrap();
        let place = facts["repository"].as_str().unwrap();
        let full = ["x1", "x2", "x3"].map(|x| f.state.orchestrator.registry().try_acquire(place, x, 6, None).unwrap()).into();
        let (sid, folder) = (f.session.clone(), repo.to_string_lossy().into_owned());
        let models = json!({ "gemini": "test-free", "qwen": "test-free", "kimi": "test-free" });
        f.state
            .db
            .call(move |conn| {
                conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [&sid, &folder])?;
                repo::write_setting(conn, "cli_model_overrides", &models)?;
                Ok(())
            })
            .await
            .unwrap();
        Started { f, repo, _full: full }
    }

    fn folder(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    async fn unasked(&self) {
        let sid = self.f.session.clone();
        let set = "UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1";
        self.f.state.db.call(move |conn| Ok(conn.execute(set, [sid])?)).await.unwrap();
    }

    async fn card(&self, tasks: Vec<Value>) {
        self.f.card("p", json!({ "proposedTasks": tasks })).await;
    }

    async fn approve(&self, more: Value) -> Result<(), String> {
        let mut request = json!({ "planId": "p", "messageId": "msg_p", "revisionCount": 0 });
        request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        approve::as_shown(&self.f.state, &self.f.session, &request).await
    }

    /// Starts one run and gives its id.
    async fn start(&self, how: Start) -> String {
        self.begin(how).await.unwrap();
        let runs = self.f.state.orchestrator.registry().all();
        assert_eq!(runs.len(), 1, "{how:?}");
        runs[0].1.run_id.clone()
    }

    /// Asks for one run; `Err` is what the user is told when none begins.
    async fn begin(&self, how: Start) -> Result<(), String> {
        let (state, session) = (&self.f.state, self.f.session.clone());
        match how {
            Start::Approved => {
                self.card(three()).await;
                self.approve(json!({})).await?;
            }
            Start::Edited => {
                self.card(three()).await;
                self.approve(json!({ "editedTasks": [task("a", "gemini"), task("b", "kimi"), task("c", "qwen"), task("d", "kimi")] }))
                    .await
                    .unwrap();
            }
            Start::Team => {
                let folder = self.folder();
                let policy =
                    json!({ "cliReviewByWorkspace": { &folder: true }, "approvedVerificationChecksByWorkspace": { &folder: ["test"] } });
                state.db.call(move |conn| store::save_policy(conn, &policy)).await.unwrap();
                self.card(three()).await;
                let template = json!({ "schema": "agentflagship-team-v1", "name": "单人", "mode": "solo",
                    "members": [{ "id": "kimi", "roles": ["implement"] }], "routing": "by-role",
                    "acceptance": { "independent": true, "checks": ["test"] } });
                let context = teams::context(state, &session, "p").await.unwrap();
                let stamp = teams::preview_team(&context, &template).unwrap()["stamp"].clone();
                self.approve(json!({ "teamChoice": { "template": template, "stamp": stamp } })).await.unwrap();
            }
            Start::Advice => {
                for i in 0..5 {
                    let run = json!({ "workspace": self.folder(), "workspaceKey": self.folder(), "sessionId": session, "threadIds": ["one"],
                        "goal": "test", "phase": "BLOCKED", "settled": true, "tasks": [task("a", "gemini")], "taskThreads": { "a": "one" },
                        "attempts": [{ "taskId": "a", "threadId": "one", "agentId": "gemini", "id": "a", "input": "x", "dependencies": {},
                            "path": "x", "branch": "x", "startedAt": 1, "exitedAt": 2, "exitCode": 0, "receipt": "PASSED",
                            "after": "a".repeat(40) }] });
                    state.db.call(move |conn| runs::save_run(conn, &format!("prior-{i}"), &run)).await.unwrap();
                }
                self.card(three()).await;
                let stamp = teams::preview(state, &session, "p").await.unwrap()["stamp"].clone();
                let choices = json!([{ "taskId": "a", "action": "accept", "member": "gemini" },
                    { "taskId": "b", "action": "change", "member": "kimi" }, { "taskId": "c", "action": "decline" }]);
                self.approve(json!({ "dispatchSelection": { "stamp": stamp, "choices": choices } })).await.unwrap();
            }
            Start::Unasked => {
                self.unasked().await;
                propose(state, self.proposal()).await?;
            }
            Start::Mention => {
                let request = intent::Request {
                    content: "改说明",
                    skill_name: None,
                    target_agent_id: Some("gemini"),
                    thinking_mode: None,
                    disable_prerequisites: true,
                    attachment_count: 0,
                };
                let directive = intent::parse(&request, &state.agents(None).await.unwrap());
                let assessment = Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] };
                let session = state.db.call(move |conn| repo::get_session(conn, &session)).await.unwrap().unwrap();
                mention::dispatch(state, &session, &directive, &assessment, vec![], "m_user").await?;
            }
            Start::Mcp => {
                self.unasked().await;
                let sid = session.clone();
                state
                    .db
                    .call(move |conn| {
                        let catalog = plugins::catalog(conn, &sid, &[])?.unwrap();
                        let item = catalog["items"].as_array().unwrap().iter().find(|i| i["id"] == "mcp:dispatch_worker").unwrap();
                        let grant = json!({ "id": item["id"], "enabled": true, "confirmed": true, "revision": item["revision"] });
                        plugins::change(conn, &sid, &grant, &[])
                    })
                    .await
                    .unwrap();
                let call = json!({ "session_id": session, "agent_id": "qwen", "task_title": "改说明", "execution_spec": "改 说明.txt",
                    "target_files": ["说明.txt"] });
                tools::call(state, "dispatch_worker", call).await.map_err(|e| e.message)?;
            }
        }
        Ok(())
    }

    async fn sql(&self, sql: String) {
        self.f.state.db.call(move |conn| Ok(conn.execute_batch(&sql)?)).await.unwrap();
    }

    /// The position of `who` is not there any more, as after an edit by hand.
    async fn lose(&self, who: &str) {
        let change = format!("UPDATE org_members SET position_id = 'pos.gone' WHERE agent_id = '{who}'");
        self.sql(format!("PRAGMA foreign_keys = OFF; {change}; PRAGMA foreign_keys = ON;")).await;
    }

    /// No run is at work or on record, and the session does not say that one is.
    async fn assert_nothing_began(&self, what: &str) {
        assert_eq!(self.f.state.orchestrator.registry().all().len(), 0, "{what}");
        let count = "SELECT count(*) FROM app_settings WHERE key LIKE 'orchestration_run:%'";
        let records: i64 = self.f.state.db.call(move |conn| Ok(conn.query_row(count, [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(records, 0, "{what}");
        assert_ne!(self.session().await["planStatus"], "EXECUTING", "{what}");
    }

    async fn session(&self) -> Value {
        let sid = self.f.session.clone();
        self.f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()
    }

    async fn messages(&self) -> Vec<Value> {
        let sid = self.f.session.clone();
        self.f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    fn proposal(&self) -> Proposal {
        Proposal {
            session_id: self.f.session.clone(),
            supervisor: "claude".into(),
            supervisor_name: "Claude".into(),
            planned: Planned {
                draft: Draft { plan_markdown: "方案".into(), proposed_tasks: three(), ..Draft::default() },
                diagnostics: vec![],
                info: json!({ "stage": 1, "attempts": [] }),
            },
            origin_message_id: "m_user".into(),
            original_goal: "改说明".into(),
            attachment_ids: vec![],
            disable_prerequisites: true,
            assessment: Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] },
            routes: Routing { policy: Value::Null, supervisor_route: None, worker_preview: None },
            existing_message_id: None,
            require_approval: false,
            attachments: vec![],
            skill_name: None,
            prerequisite_names: vec![],
        }
    }

    async fn stored(&self, run: &str) -> Value {
        self.f.run(run).await.unwrap()
    }

    /// The record as it lies in the database, without `taskWays` and `routes` and with names for what is new in every run.
    async fn text(&self, run_id: &str) -> String {
        let key = format!("orchestration_run:{run_id}");
        let read = "SELECT value_json FROM app_settings WHERE key = ?1";
        let raw: String = self.f.state.db.call(move |conn| Ok(conn.query_row(read, [key], |r| r.get(0))?)).await.unwrap();
        let run: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(run.to_string(), raw, "reading and writing it again changes nothing");
        let kept: serde_json::Map<String, Value> = run
            .as_object()
            .unwrap()
            .iter()
            .filter(|(k, _)| !["taskWays", "routes", "thinking", "cardBefore"].contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut text = Value::Object(kept).to_string();
        let threads = run["threadIds"].as_array().unwrap().iter().enumerate().map(|(i, t)| (t.clone(), format!("<thread {i}>")));
        let known = [
            (&run["candidatePath"], "<candidate path>"),
            (&run["candidateBranch"], "<candidate branch>"),
            (&run["repository"], "<repository>"),
            (&run["workspace"], "<workspace>"),
            (&run["originalSha"], "<sha>"),
            (&run["sessionId"], "<session>"),
            (&run["runId"], "<run>"),
            (&run["planId"], "<plan>"),
            // Both come from the clock: when the policy was saved, and a hash over the folder and that policy.
            (&run["policy"]["updatedAt"], "<time>"),
            (&run["team"]["stamp"], "<stamp>"),
        ]
        .map(|(v, name)| (v.clone(), name.to_string()));
        for (value, name) in
            known.into_iter().chain(threads).filter(|(v, _)| v.is_string() || v.as_i64().is_some_and(|n| n > 1_000_000_000_000))
        {
            text = text.replace(&value.to_string(), &json!(name).to_string());
        }
        text
    }

    /// Stores an organization, as the user saves one.
    async fn organize(&self, draft: Value) {
        let draft: org::model::Draft = serde_json::from_value(draft).unwrap();
        let saved = move |conn: &mut rusqlite::Connection| {
            let revision = org::store::load(conn).unwrap().revision;
            Ok(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok_and(|(_, changed)| changed))
        };
        assert!(self.f.state.db.call(saved).await.unwrap());
    }

    /// The live run saves itself, as every step of it does.
    async fn save(&self, run_id: &str) {
        let (run, _) = self.f.state.orchestrator.registry().run(run_id).unwrap();
        let run = run.lock().await;
        for phase in ["PREPARING", "REVIEWING", "RUNNING"] {
            managed::persist(&self.f.state, &run, phase, None).await.unwrap();
        }
    }

    /// The reviewer sends `task` back: the same run goes on.
    async fn rework(&self, run_id: &str, task: &str) {
        let (run, _) = self.f.state.orchestrator.registry().run(run_id).unwrap();
        let reason = delivery::Reason {
            message: "不对".into(),
            evidence: vec!["diff".into()],
            tasks: vec![task.into()],
            criteria: vec![format!("{task}:1")],
        };
        assert!(finish::requeue(&self.f.state, &mut *run.lock().await, &[reason], &"0".repeat(40)).await);
    }

    /// The kernel stops and starts again: nothing of the run is in memory. Nobody was started here, so with its card
    /// the run would give the approval back (`take_back`); this is about one that goes on.
    async fn restart(&self, run_id: &str) {
        let id = run_id.to_string();
        let drop_card =
            "UPDATE app_settings SET value_json = json_remove(value_json, '$.cardBefore') WHERE key = 'orchestration_run:' || ?1";
        self.f.state.db.call(move |conn| Ok(conn.execute(drop_card, [id])?)).await.unwrap();
        self.f.state.orchestrator.registry().remove(run_id);
        assert_eq!(self.f.state.db.call(runs::recover).await.unwrap(), 1);
        assert_eq!(self.stored(run_id).await["phase"], "INTERRUPTED");
    }

    /// What the user answers on the recovery card of the run.
    async fn answer(&self, run_id: &str, more: Value) {
        let run = self.stored(run_id).await;
        let mut request = json!({ "revision": run["revision"], "expectedSha": run["candidateSha"],
            "idempotencyKey": format!("k{}", run["revision"]) });
        request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let roster = recovery::agents(&self.f.state, "claude").await;
        let seen = recovery::inspect(&self.f.state, &run, &roster, run["phase"] == "RUNNING").await.map_err(|e| e.message).unwrap().preview;
        let offers = seen["suggestion"]["alternatives"].as_array().cloned().unwrap_or_default();
        request["shown"] = match offers.iter().find(|a| more["action"] == "reassign" && a["id"] == more["agentId"]) {
            Some(offer) => offer["shown"].clone(),
            None => seen["shown"].clone(),
        };
        recovery_ops::confirm(&self.f.state, &self.f.session, run_id, &request).await.unwrap();
    }
}

/// A member without a position below the supervisor, who may then be given work (G1).
fn below(id: &str) -> Value {
    json!({ "agentId": id, "positionId": null, "departmentId": null, "reportsTo": "claude", "personalDuty": "", "limits": {} })
}

/// An enforced organization in which nobody is refused anything; two of them differ in `name` and `rank`.
fn organization(name: &str, rank: i64) -> Value {
    let grants = json!({ "canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
        "writeScope": ["a/", "b/", "c/", "d/", "direct/", "mention/", "task_1/"], "timeLimitSecs": 600, "maxTasksPerRun": 3, "maxAttempts": 2 });
    json!({ "enforced": true, "rules": { "subtreeDispatch": true, "reviewerOutranks": false },
        "positions": [{ "id": "pos_0000000000000001", "name": name, "rank": rank, "badge": "teal", "grants": grants,
            "duties": { "summary": "写代码", "items": [], "focusRoles": ["docs"], "tags": [] }, "payMultiplierPct": 100, "sortOrder": 0 }],
        "departments": [],
        "members": [{ "agentId": "gemini", "positionId": "pos_0000000000000001", "departmentId": null, "reportsTo": "claude",
            "personalDuty": "细心", "limits": { "maxTasksPerRun": 2 } }, below("kimi"), below("qwen")] })
}

/// `organization(name, rank)` as a run keeps it: names, ranks and permissions, no duties and no pay.
fn kept(name: &str, rank: i64) -> Value {
    let all = organization(name, rank);
    json!({ "rules": { "subtreeDispatch": true, "reviewerOutranks": false },
        "positions": [{ "id": "pos_0000000000000001", "name": name, "rank": rank, "grants": all["positions"][0]["grants"],
            "focusRoles": ["docs"] }],
        "members": [{ "agentId": "gemini", "positionId": "pos_0000000000000001", "reportsTo": "claude", "limits": { "maxTasksPerRun": 2 } },
            { "agentId": "kimi", "positionId": null, "reportsTo": "claude", "limits": {} },
            { "agentId": "qwen", "positionId": null, "reportsTo": "claude", "limits": {} }] })
}

/// One start, with the switch off and with it on. Off: the way of each task and, apart from that, the
/// bytes of the kernel before R3b. On: the organization of that moment too, whatever is changed later.
async fn starts(how: Start, ways: Value) {
    let baseline: Value = serde_json::from_str(include_str!("org_stamp_baseline.json")).unwrap();
    let s = Started::new("stamp-off").await;
    let mut off = organization("员工", 5);
    off["enforced"] = json!(false);
    s.organize(off).await;
    let id = s.start(how).await;
    let run = s.stored(&id).await;
    assert_eq!(run["taskWays"], ways, "{how:?}, off");
    assert!(run.get("org").is_none(), "{how:?}: {run}");
    // Who may do what is kept for exactly the tasks there are.
    let tasks: Vec<&String> = run["taskThreads"].as_object().unwrap().keys().collect();
    let routes = run["routes"].as_object().unwrap();
    assert_eq!(routes.len(), tasks.len(), "{how:?}: {run}");
    assert!(tasks.iter().all(|t| routes[t.as_str()][0]["agentId"].is_string()), "{how:?}: {run}");
    // The thinking level asked for: of the message, of the plan that starts by itself; none where each task has its own.
    let thinking = match how {
        Start::Mention | Start::Unasked => json!("low"),
        _ => Value::Null,
    };
    assert_eq!(run.get("thinking"), Some(&thinking), "{how:?}: {run}");
    // The card as it was, for as long as nobody was started; a start without a card has none.
    let card = &run["cardBefore"]["status"];
    let no_card = matches!(how, Start::Mention | Start::Unasked | Start::Mcp);
    assert_eq!(card, &if no_card { Value::Null } else { json!("PENDING") }, "{how:?}: {run}");
    assert_eq!(s.text(&id).await, baseline[format!("{how:?}")].as_str().unwrap(), "{how:?}");
    s.f.end().await;

    let s = Started::new("stamp-on").await;
    s.organize(organization("员工", 5)).await;
    let id = s.start(how).await;
    let run = s.stored(&id).await;
    assert_eq!((&run["org"], &run["taskWays"]), (&kept("员工", 5), &ways), "{how:?}, on");
    s.organize(organization("经理", 2)).await;
    s.save(&id).await;
    let run = s.stored(&id).await;
    assert_eq!((&run["org"], &run["taskWays"]), (&kept("员工", 5), &ways), "{how:?}, changed later");
    s.f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_plan() {
    starts(Start::Approved, json!({ "a": "auto", "b": "auto", "c": "auto" })).await;
}

// Only a task given to somebody else is the user's choice; one the user added is not locked, so not named.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_with_another_member() {
    starts(Start::Edited, json!({ "a": "auto", "b": "named", "c": "auto", "d": "auto" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_with_a_team_template() {
    starts(Start::Team, json!({ "a": "named", "b": "named", "c": "named" })).await;
}

// Taken, changed and declined.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_with_dispatch_advice() {
    starts(Start::Advice, json!({ "a": "advice", "b": "advice", "c": "auto" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_needs_no_approval() {
    starts(Start::Unasked, json!({ "a": "auto", "b": "auto", "c": "auto" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mention() {
    starts(Start::Mention, json!({ "direct": "mention" })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_dispatching_through_mcp() {
    starts(Start::Mcp, json!({ "task_1": "mcp" })).await;
}

/// A plan whose tasks are called like those of other starts, two of them given to other members.
async fn misnamed(s: &Started) -> String {
    let ids = ["a", "direct", "mention", "task_1"];
    s.card(ids.map(|id| task(id, "gemini")).to_vec()).await;
    let edited = [task("a", "gemini"), task("direct", "kimi"), task("mention", "gemini"), task("task_1", "qwen")];
    s.approve(json!({ "editedTasks": edited })).await.unwrap();
    "run_p".into()
}

// The task given to somebody else on the recovery card of a live run stays so through every later save,
// rework, restart and resume; the other tasks keep their way, whatever they are called.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_given_away_on_a_recovery_card_keeps_that_way() {
    let s = Started::new("stamp-reassign").await;
    s.organize(organization("员工", 5)).await;
    let id = misnamed(&s).await;
    let run = s.stored(&id).await;
    assert_eq!(run["taskWays"], json!({ "a": "auto", "direct": "named", "mention": "auto", "task_1": "named" }));
    // The member named goes away; its task has not begun.
    s.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == "kimi").for_each(|c| c["installed"] = json!(false));
    let sid = s.f.session.clone();
    let session = s.f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let previews = recovery::previews(&s.f.state, &session, &[run]).await.unwrap();
    assert_eq!(previews[0]["suggestion"]["taskId"], "direct", "{previews:?}");
    s.answer(&id, json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen" })).await;
    s.organize(organization("经理", 2)).await;

    let ways = json!({ "a": "auto", "direct": "recovery", "mention": "auto", "task_1": "named" });
    let check = async |when: &str| {
        let run = s.stored(&id).await;
        assert_eq!((&run["taskWays"], &run["org"]), (&ways, &kept("员工", 5)), "{when}");
        assert_eq!(run["lockedAgentIds"], json!({ "direct": "qwen", "task_1": "qwen" }), "{when}");
    };
    check("given away").await;
    s.save(&id).await;
    check("saved again").await;
    s.rework(&id, "direct").await;
    s.rework(&id, "a").await;
    check("reworked").await;
    s.restart(&id).await;
    check("after a restart").await;
    s.answer(&id, json!({ "action": "resume" })).await;
    check("resumed").await;
    s.save(&id).await;
    s.rework(&id, "mention").await;
    check("saved and reworked after that").await;
    s.f.end().await;
}

// A run nobody approved writes its first record itself. Once written, only the record has these keys: the
// live run does not bring them back over what stands there.
#[tokio::test(flavor = "multi_thread")]
async fn a_live_run_never_writes_over_what_the_record_says() {
    for (how, task) in [(Start::Mention, "direct"), (Start::Mcp, "task_1")] {
        let s = Started::new("stamp-live").await;
        s.organize(organization("员工", 5)).await;
        let id = s.start(how).await;
        let mut changed = s.stored(&id).await;
        changed["taskWays"][task] = json!("recovery");
        changed["org"] = kept("别的", 9);
        let rid = id.clone();
        s.f.state.db.call(move |conn| runs::save_run(conn, &rid, &changed)).await.unwrap();
        s.save(&id).await;
        s.rework(&id, task).await;
        let run = s.stored(&id).await;
        assert_eq!((&run["taskWays"], &run["org"]), (&json!({ task: "recovery" }), &kept("别的", 9)), "{how:?}");
        s.f.end().await;
    }
}

/// `misnamed`, with the record a kernel before these keys would have left.
async fn old_record(s: &Started) -> String {
    let id = misnamed(s).await;
    let mut old = s.stored(&id).await;
    for key in ["taskWays", "org"] {
        old.as_object_mut().unwrap().shift_remove(key);
    }
    let key = format!("orchestration_run:{id}");
    s.f.state.db.call(move |conn| repo::write_setting(conn, &key, &old)).await.unwrap();
    id
}

// A record from before these keys never gets them, not even while the organization is enforced: what is
// missing counts as unknown, and is held to every way.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_record_stays_as_it_is() {
    let s = Started::new("stamp-old").await;
    s.organize(organization("员工", 5)).await;
    let id = old_record(&s).await;
    let check = async |when: &str| {
        let run = s.stored(&id).await;
        assert!(run.get("taskWays").is_none() && run.get("org").is_none(), "{when}: {run}");
    };
    s.save(&id).await;
    check("saved").await;
    s.rework(&id, "direct").await;
    check("reworked").await;
    s.restart(&id).await;
    check("after a restart").await;
    s.answer(&id, json!({ "action": "resume" })).await;
    check("resumed").await;
    s.save(&id).await;
    check("saved after that").await;
    s.f.end().await;
}

// Giving away one task of such a record says so of that task and of nothing else: the other tasks stay
// unknown, held to every way, and are not taken for dispatched by the kernel.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_of_an_old_record_given_away_is_the_only_one_named() {
    let s = Started::new("stamp-old-given").await;
    s.organize(organization("员工", 5)).await;
    let id = old_record(&s).await;
    s.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == "kimi").for_each(|c| c["installed"] = json!(false));
    s.answer(&id, json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen" })).await;
    let check = async |when: &str| {
        let run = s.stored(&id).await;
        assert_eq!(run["taskWays"], json!({ "direct": "recovery" }), "{when}");
        assert!(run.get("org").is_none(), "{when}: {run}");
        let applied = s.f.state.db.call(move |conn| org::effective::Applied::for_run(conn, &run)).await.unwrap();
        assert!(applied.in_force(), "{when}");
        for (task, way) in [
            ("direct", org::effective::Way::Recovery),
            ("a", org::effective::Way::Unknown),
            ("mention", org::effective::Way::Unknown),
            ("task_1", org::effective::Way::Unknown),
        ] {
            assert_eq!(applied.way_of(task), way, "{when}: {task}");
        }
    };
    check("given away").await;
    s.save(&id).await;
    s.rework(&id, "direct").await;
    check("saved and reworked").await;
    s.restart(&id).await;
    s.answer(&id, json!({ "action": "resume" })).await;
    s.save(&id).await;
    check("restarted, resumed and saved").await;
    s.f.end().await;
}

// What a start says is for a run without a record. With one, the record stands, also where it says nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_adds_nothing_to_a_record() {
    let s = Started::new("stamp-given").await;
    s.organize(organization("员工", 5)).await;
    // The state it was approved against, as every approval stores it: no run starts without.
    let mut record = managed::approval_workspace(&s.folder()).await.unwrap();
    record.extend(json!({ "sessionId": s.f.session, "phase": "PREPARING", "threadIds": [] }).as_object().unwrap().clone());
    let record = Value::Object(record);
    s.f.state.db.call(move |conn| runs::save_run(conn, "run_given", &record)).await.unwrap();
    let options = DispatchOptions { run_id: "run_given".into(), way: Some(org::effective::Way::Mention), ..Default::default() };
    dispatch(&s.f.state, &s.f.session, &three(), "改说明", options).await.unwrap();
    let run = s.stored("run_given").await;
    assert_eq!(run["phase"], "RUNNING");
    assert!(run.get("taskWays").is_none() && run.get("org").is_none(), "{run}");
    s.f.end().await;
}

// No run has a task without a name: a plan with one is not approved.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_without_a_name_starts_nothing() {
    let s = Started::new("stamp-blank").await;
    let mut blank = task("a", "gemini");
    blank["id"] = json!("");
    s.card(vec![blank]).await;
    assert!(s.approve(json!({})).await.unwrap_err().contains("任务 ID 无效"));
    assert!(s.f.run("run_p").await.is_none());
    s.f.end().await;
}

// ---- what lets no run begin ----

/// The ways to begin a run that differ in the code: with a card, without one, and by the dispatcher itself.
const BEGINNINGS: [Start; 4] = [Start::Approved, Start::Unasked, Start::Mention, Start::Mcp];

/// `organization`, with everybody in the position that allows everything.
fn staffed(enforced: bool) -> Value {
    let mut all = organization("员工", 5);
    all["enforced"] = json!(enforced);
    all["rules"]["subtreeDispatch"] = json!(false);
    let seat = |id: &str| json!({ "agentId": id, "positionId": "pos_0000000000000001", "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {} });
    all["members"] = json!(["claude", "gemini", "kimi", "qwen"].map(seat));
    all["positions"][0]["grants"]["writeScope"] = json!([]);
    all
}

/// After a refused start: `why` was told, and a plan, which was paid for, waits on its card.
async fn assert_refused(s: &Started, how: Start, begun: Result<(), String>, why: &str, what: &str) {
    refused_with(s, how, begun, why, ("组织架构", &format!("方案没有自动开始，留在方案卡上等你批准。{why}")), what).await;
}

/// The same; `event`: who tells it of a plan that was to begin by itself, and how.
async fn refused_with(s: &Started, how: Start, begun: Result<(), String>, why: &str, event: (&str, &str), what: &str) {
    s.assert_nothing_began(what).await;
    let messages = s.messages().await;
    if let Start::Unasked = how {
        assert_eq!(begun, Ok(()), "{what}: the plan itself is there");
        let told = messages.last().unwrap();
        assert_eq!((&told["senderName"], &told["type"]), (&json!(event.0), &json!("SYSTEM_EVENT")), "{what}");
        assert_eq!(told["content"], event.1, "{what}");
    } else {
        assert!(begun.as_ref().is_err_and(|told| told.contains(why)), "{what}: {begun:?}");
    }
    if let Start::Unasked | Start::Approved = how {
        let cards: Vec<&Value> = messages.iter().filter(|m| m["type"] == "PLAN_APPROVAL_CARD").collect();
        assert_eq!(cards.len(), 1, "{what}");
        let plan = &cards[0]["planPayload"];
        assert_eq!((&plan["status"], plan.get("runId")), (&json!("PENDING"), None), "{what}: {plan}");
        assert_eq!(plan["proposedTasks"].as_array().unwrap().len(), 3, "{what}");
    }
}

// What cannot be read lets nothing begin, by any way; the card stays and can be approved once it can.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_begins_while_the_organization_cannot_be_read() {
    for how in BEGINNINGS {
        let s = Started::new("start-unread").await;
        s.organize(staffed(true)).await;
        s.sql("UPDATE org_positions SET grants_json = json_object('was', json(grants_json))".into()).await;
        let begun = s.begin(how).await;
        let why = if let Start::Mcp = how { "读不出来" } else { org::unreadable::REFUSED };
        // Found before the plan is stored, where the tasks are asked about (`barred_now`).
        let event = format!("方案没有自动开始，改成了等你批准。“改 a”、“改 b”、“改 c”：{why}");
        refused_with(&s, how, begun, why, ("派工", &event), &format!("{how:?}")).await;
        if let Start::Unasked = how {
            assert_eq!(s.session().await["planStatus"], "AWAITING_PLAN_APPROVAL");
            s.sql("UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was')".into()).await;
            let card = s.messages().await.into_iter().find(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap();
            let request = json!({ "planId": card["planPayload"]["planId"], "messageId": card["id"], "revisionCount": 0 });
            approve::as_shown(&s.f.state, &s.f.session, &request).await.unwrap();
            assert_eq!(s.f.state.orchestrator.registry().all().len(), 1, "approved later, it runs");
        }
        s.f.end().await;
    }
}

// Whoever leads and reviews the run, or was named by the user for its task, has to have a position that is there. The
// refusal says who it is, what is wrong, and both ways out. In the place of anybody else others do the task.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_begins_with_somebody_whose_position_is_gone() {
    for how in BEGINNINGS {
        // Whoever is first on the list of a task does it; the member a card names need not be.
        let s = Started::new("start-whole").await;
        s.organize(staffed(true)).await;
        let run = s.start(how).await;
        let routes = s.stored(&run).await["routes"].clone();
        let worker = routes.as_object().unwrap().values().next().unwrap()[0]["agentId"].as_str().unwrap().to_string();
        s.f.end().await;
        for who in [worker.as_str(), "claude"] {
            let s = Started::new("start-lost").await;
            s.organize(staffed(true)).await;
            s.lose(who).await;
            if who != "claude" && !matches!(how, Start::Mention | Start::Mcp) {
                let run = s.start(how).await;
                let routes = s.stored(&run).await["routes"].clone();
                assert!(!routes.to_string().contains(&format!("\"agentId\":\"{who}\"")), "{how:?} {who}: {routes}");
                s.f.end().await;
                continue;
            }
            let begun = s.begin(how).await;
            if let (Start::Mcp, "claude") = (how, who) {
                // Who leads may use no tool then; that is said before the start is asked for.
                s.assert_nothing_began("mcp").await;
                assert!(begun.unwrap_err().contains("“claude”的职位在组织架构里找不到了"));
            } else {
                let why = format!(
                    "这一轮没有开始：“{who}”的职位在组织架构里找不到了，不知道允许做什么。请在“设置 → 团队 → 组织架构”里重新选一个职位，或者关掉职位限制，然后再试一次。"
                );
                assert_refused(&s, how, begun, &why, &format!("{how:?} {who}")).await;
            }
            s.f.end().await;
        }
    }
}

// R9-R5: everybody a run needs is asked by himself: who leads it, whom the user named for a task though the list
// begins with somebody else, who is first on a list, and whom the card names where the list is empty. Who is on a
// list only to take over is not, however the leader is spelled.
#[tokio::test(flavor = "multi_thread")]
async fn each_one_a_run_needs_is_asked_by_himself() {
    let s = Started::new("start-needed").await;
    s.organize(staffed(true)).await;
    s.lose("kimi").await;
    let ask = async |supervisor: &'static str, named: Value, card: &'static str, listed: Value| {
        let state = s.f.state.clone();
        let begun = s.f.state.db.call(move |conn| {
            let (tasks, routes) = ([task("a", card)], json!({ "a": listed }));
            let needed = org::supervise::Needed { supervisor, locked: named.as_object().unwrap(), tasks: &tasks, routes };
            Ok(org::supervise::start_facts(&state, conn, &[], needed).map(|(_, routes)| routes).map_err(|e| (e.code, e.message)))
        });
        begun.await.unwrap()
    };
    let on = |ids: &[&str]| ids.iter().map(|id| json!({ "agentId": id })).collect::<Value>();
    let gone = [
        ask("kimi", json!({}), "gemini", on(&["gemini"])).await,
        ask(" KIMI ", json!({}), "gemini", on(&["gemini"])).await,
        ask("claude", json!({ "a": "kimi" }), "gemini", on(&["gemini"])).await,
        ask("claude", json!({}), "gemini", on(&["kimi", "gemini"])).await,
        ask("claude", json!({}), "kimi", on(&[])).await,
        ask("claude", json!({}), "kimi", Value::Null).await,
    ];
    for (i, refused) in gone.into_iter().enumerate() {
        let (code, why) = refused.unwrap_err();
        assert!(code == Some(org::supervise::POSITION_LOST_CODE) && why.contains("“kimi”"), "{i}: {why}");
    }
    let begun = ask("Claude", json!({ "a": "gemini" }), "kimi", on(&["gemini", "kimi", "qwen"])).await;
    assert_eq!(begun, Ok(json!({ "a": on(&["gemini", "qwen"]) })));
    s.f.end().await;
}

// Somebody who takes no part holds nobody up, and is not on the lists of those who could take over. With the
// limits off nobody is looked at, and the lists are what they were.
#[tokio::test(flavor = "multi_thread")]
async fn somebody_who_takes_no_part_does_not_hold_a_run_up() {
    let listed =
        |run: &Value| run["routes"].as_object().unwrap().values().any(|l| l.as_array().unwrap().iter().any(|e| e["agentId"] == "kimi"));
    for how in BEGINNINGS {
        let s = Started::new("start-bystander").await;
        s.organize(staffed(true)).await;
        s.lose("kimi").await;
        let run = s.start(how).await;
        assert!(!listed(&s.stored(&run).await), "{how:?}");
        s.f.end().await;

        let s = Started::new("start-lost-off").await;
        s.organize(staffed(false)).await;
        for who in ["claude", "gemini", "kimi", "qwen"] {
            s.lose(who).await;
        }
        let run = s.start(how).await;
        let run = s.stored(&run).await;
        assert!(run.get("org").is_none(), "{how:?}");
        assert_eq!(listed(&run), matches!(how, Start::Approved | Start::Unasked), "{how:?}");
        s.f.end().await;
    }
}

#[path = "entry_limits_tests.rs"]
mod entry_limits;

/// `organization`, in which `change` is laid over what the only position allows, and `members` hold it.
fn limited(change: Value, members: &[&str]) -> Value {
    let mut org = organization("员工", 5);
    org["rules"]["subtreeDispatch"] = json!(false);
    org["positions"][0]["grants"].as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    let seat = |id: &&str| {
        json!({ "agentId": id, "positionId": "pos_0000000000000001", "departmentId": null, "reportsTo": null,
        "personalDuty": "", "limits": {} })
    };
    org["members"] = members.iter().map(seat).collect();
    org
}

// A plan that would start by itself with a task positions keep everybody from becomes a card. The user finds the
// reason in the session, and nothing has begun.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_nobody_may_do_does_not_start_by_itself() {
    let s = Started::new("limits-auto").await;
    s.organize(limited(json!({ "autoDispatch": false }), &["gemini", "qwen", "kimi"])).await;
    s.unasked().await;
    propose(&s.f.state, s.proposal()).await.unwrap();
    assert!(s.f.state.orchestrator.registry().all().is_empty(), "started");
    let sid = s.f.session.clone();
    let read = move |conn: &mut rusqlite::Connection| {
        Ok((repo::list_messages(conn, &sid)?, repo::list_managed_runs(conn, Some(&sid))?, repo::get_session(conn, &sid)?.unwrap()))
    };
    let (messages, runs, session) = s.f.state.db.call(read).await.unwrap();
    assert_eq!((runs.len(), &session["planStatus"]), (0, &json!("AWAITING_PLAN_APPROVAL")));
    let cards: Vec<&Value> = messages.iter().filter(|m| m["type"] == "PLAN_APPROVAL_CARD").collect();
    assert_eq!((cards.len(), &cards[0]["planPayload"]["status"]), (1, &json!("PENDING")), "{messages:?}");
    let told = messages.iter().find(|m| m["type"] == "SYSTEM_EVENT").unwrap_or_else(|| panic!("no reason: {messages:?}"));
    let told = told["content"].as_str().unwrap();
    assert!(
        told.starts_with("方案没有自动开始，改成了等你批准。“改 a”、“改 b”、“改 c”：“gemini”的职位“员工”只接指名派给他的任务"),
        "{told}"
    );
    assert!(told.contains("主控不会自己顶上"), "{told}");
    s.f.end().await;
}

// The recovery list offers a task to nobody whose position keeps from taking over (P9), and a click made up for one is
// refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_who_may_not_take_over_is_not_offered() {
    let s = Started::new("limits-takeover").await;
    s.organize(limited(json!({}), &["qwen"])).await;
    let id = misnamed(&s).await;
    s.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == "kimi").for_each(|c| c["installed"] = json!(false));
    let run = s.stored(&id).await;
    let sid = s.f.session.clone();
    let session = s.f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let offers = async || {
        let all = recovery::previews(&s.f.state, &session, std::slice::from_ref(&run)).await.unwrap();
        let offers = all[0]["suggestion"]["alternatives"].as_array().unwrap().clone();
        (all[0].clone(), offers.iter().map(|a| a["id"].as_str().unwrap().to_string()).collect::<Vec<_>>())
    };
    let (seen, names) = offers().await;
    assert!(names.contains(&"qwen".into()) && names.contains(&"gemini".into()), "{names:?}");
    let shown = seen["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"].clone();
    s.organize(limited(json!({ "recoveryPickable": false }), &["qwen"])).await;
    assert_eq!(offers().await.1, ["gemini"]);
    let click = async |shown: Value, key: &str| {
        let request = json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen", "shown": shown, "revision": run["revision"],
            "expectedSha": run["candidateSha"], "idempotencyKey": key });
        recovery_ops::confirm(&s.f.state, &s.f.session, &id, &request).await.unwrap_err()
    };
    assert_eq!(click(shown, "k1").await.code, Some("ORG_ASSIGNMENT_REFUSED"));
    // Nor by a yes to nobody at all.
    let nobody = super::shown::reassign(&run, "direct", "qwen", &[]);
    assert_eq!(click(json!(nobody), "k2").await.code, Some("ORG_ASSIGNMENT_REFUSED"));
    assert_eq!(s.stored(&id).await["lockedAgentIds"]["direct"], "kimi");
    s.f.end().await;
}

// While the run works, its recovery card looks at neither folder: the look before the task is given away is
// the only one. Afterwards nothing is kept of the click, so the same one is good once the draft is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_is_not_given_away_over_a_draft() {
    let s = Started::new("stamp-draft").await;
    let id = misnamed(&s).await;
    s.f.state.cli_store.write().unwrap().iter_mut().filter(|c| c["id"] == "kimi").for_each(|c| c["installed"] = json!(false));
    let run = s.stored(&id).await;
    let sid = s.f.session.clone();
    let session = s.f.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let seen = recovery::previews(&s.f.state, &session, std::slice::from_ref(&run)).await.unwrap();
    let digest = seen[0]["suggestion"]["alternatives"].as_array().unwrap().iter().find(|a| a["id"] == "qwen").unwrap()["shown"].clone();
    let request = json!({ "action": "reassign", "taskId": "direct", "agentId": "qwen", "shown": digest, "revision": run["revision"],
        "expectedSha": run["candidateSha"], "idempotencyKey": "k-draft" });
    let candidate = std::path::PathBuf::from(run["candidatePath"].as_str().unwrap());
    let thread = run["taskThreads"]["direct"].as_str().unwrap().to_string();
    let live = s.f.state.orchestrator.registry().run(&id).unwrap().0;
    let locks = live.lock().await.locks.clone();
    assert_eq!(locks["direct"], "kimi");
    let as_it_was = managed::get_thread(&s.f.state, &thread).await.unwrap();
    for (folder, why) in [(s.repo.to_path_buf(), DRAFT_IN_PROJECT), (candidate, DRAFT_IN_CANDIDATE)] {
        std::fs::write(folder.join("draft.txt"), "mine\n").unwrap();
        let answer = recovery_ops::confirm(&s.f.state, &s.f.session, &id, &request).await;
        assert!(answer.is_err(), "given away over a draft: {answer:?}");
        let refused = answer.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code, refused.message.as_str()), (409, Some("RECOVERY_CONFLICT"), why));
        assert_eq!(s.stored(&id).await, run, "{why}");
        assert_eq!(live.lock().await.locks, locks, "{why}");
        assert_eq!(managed::get_thread(&s.f.state, &thread).await.unwrap(), as_it_was, "{why}");
        std::fs::remove_file(folder.join("draft.txt")).unwrap();
    }
    let given = recovery_ops::confirm(&s.f.state, &s.f.session, &id, &request).await.unwrap();
    assert_eq!((&given["duplicate"], &live.lock().await.locks["direct"]), (&json!(false), &json!("qwen")));
    s.f.end().await;
}

// Every forward-moving entry refuses when git is too old, missing or silent, leaving approvals, cards, sessions and
// disk untouched; cleanup and read-only entries keep working when git cannot be asked.
#[tokio::test(flavor = "multi_thread")]
async fn no_run_starts_with_an_old_git() {
    let s = Started::new("stamp-git").await;
    let (state, session) = (s.f.state.clone(), s.f.session.clone());
    let folder = state.data_dir.clone();
    let runs_count = async || {
        let read = "SELECT COUNT(*) FROM app_settings WHERE key LIKE 'orchestration_run:%'";
        state.db.call(move |conn| Ok(conn.query_row(read, [], |r| r.get::<_, i64>(0))?)).await.unwrap()
    };
    s.card(three()).await;
    let card = s.f.plan("p").await;
    let session_before = s.session().await;
    let cases = [
        (Some("git version 2.35.9"), "这台电脑上的 Git 是 2.35.9，版本太旧，至少要 2.36。请到 https://git-scm.com/downloads 升级"),
        (None, "这台电脑上没有找到 Git"),
        (Some("no tools"), "没有问到这台电脑上 Git 的版本（它回答的是：no tools）"),
    ];
    for (git, words) in cases {
        let _other = pretend::git(&folder, git);
        // 1. approve
        let refused = s.approve(json!({})).await.expect_err("approved");
        assert!(refused.starts_with(words), "approve: {refused}");
        // 2. dispatch
        let options = DispatchOptions { run_id: "run_x".into(), ..DispatchOptions::default() };
        let refused = dispatch(&state, &session, &three(), "改说明", options).await.expect_err("dispatched");
        assert!(refused.starts_with(words), "dispatch: {refused}");
        // 3. @ mention
        let req_m = intent::Request {
            content: "改说明",
            skill_name: None,
            target_agent_id: Some("kimi"),
            thinking_mode: None,
            disable_prerequisites: true,
            attachment_count: 0,
        };
        let directive = intent::parse(&req_m, &state.agents(None).await.unwrap());
        let assessment = Assessment { level: Level::Low, score: 1, mode: "auto".into(), reasons: vec![] };
        let mut mention_events = state.hub.tap_for_test();
        let refused = mention::dispatch(&state, &session_before, &directive, &assessment, vec![], "m_dir").await.expect_err("mentioned");
        assert!(refused.starts_with(words), "mention: {refused}");
        let session_updates: Vec<Value> =
            std::iter::from_fn(|| mention_events.try_recv().ok()).filter(|e| e["type"] == "SESSION_UPDATED").collect();
        assert!(session_updates.is_empty(), "mention touched session status before checking git: {session_updates:?}");
        // 4. planning (chat::orchestrate)
        let req = UserRequest { content: "帮我规划".into(), ..Default::default() };
        let refused = chat::orchestrate(&state, &session, req, vec![], "m_plan").await.expect_err("planned");
        assert!(refused.starts_with(words), "plan: {refused}");
        // 5. revise plan
        let rev = plan_revise::CardRequest { plan_id: "p".into(), message_id: Some("msg_p".into()), text: Some("改一下".into()) };
        let refused = plan_revise::revise(&state, &session, rev).await.expect_err("revised");
        assert!(refused.message.starts_with(words), "revise: {}", refused.message);
        // Nothing changed.
        assert_eq!((s.f.plan("p").await, runs_count().await), (card.clone(), 0), "{words}");
        assert_eq!(s.session().await["planStatus"], session_before["planStatus"], "{words}");
        assert!(state.orchestrator.registry().all().is_empty(), "{words}");
    }

    // Read-only plan card & dispatch/team previews keep working when git cannot be asked.
    {
        let _unknown = pretend::git(&folder, Some("no tools"));
        let digest = shown::plan_card(&state, &session, "p", Some("msg_p"), &json!({})).await.unwrap();
        assert!(digest["digest"].as_str().is_some_and(|s| !s.is_empty()), "{digest}");
        let ctx = teams::context(&state, &session, "p").await.unwrap();
        assert!(ctx.dispatch["hints"].is_array());
    }

    // 6. MCP dispatch_worker & 7. auto-start propose (requirePlanApproval = false).
    s.unasked().await;
    for (git, words) in cases {
        let _other = pretend::git(&folder, git);
        let args = json!({ "agent_id": "kimi", "task_title": "改 a", "execution_spec": "改 a/a.txt", "target_files": ["a/a.txt"] });
        let refused = tools::dispatch_worker(&state, &args, &session).await.expect_err("mcp dispatched");
        assert!(refused.message.starts_with(words), "mcp: {}", refused.message);
        let mut events = state.hub.tap_for_test();
        propose(&state, s.proposal()).await.unwrap();
        assert_eq!((runs_count().await, state.orchestrator.registry().all().len()), (0, 0), "propose: {words}");
        let told: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok()).filter(|e| e["type"] == "ERROR").collect();
        assert!(told.len() == 1 && told[0]["message"].as_str().unwrap().starts_with(words), "propose: {told:?}");
    }

    // 8. held scheduled turn click ("现在开始") stays PENDING when git cannot be used.
    let held_card = json!({
        "planId": "held_1", "status": "PENDING", "originMessageId": "m_origin", "originalGoal": "查一下",
        "attachmentIds": [], "planMarkdown": "等待开始", "proposedTasks": [], "revisionCount": 0, "feedbackHistory": [],
        "heldTurn": { "reason": "supervisor_not_read_only", "trigger": "scheduled", "supervisorId": "claude", "supervisorName": "claude" }
    });
    s.f.card("held_1", held_card).await;
    for (git, words) in cases {
        let _other = pretend::git(&folder, git);
        let req = json!({ "planId": "held_1", "messageId": "msg_held_1", "revisionCount": 0 });
        let refused = approve::approve(&state, &session, &req).await.expect_err("held turn started");
        assert!(refused.message.starts_with(words), "held_turn: {}", refused.message);
        assert_eq!(s.f.plan("held_1").await["status"], "PENDING", "{words}");
    }
    // Cancelling a pending card is cleanup and must not be blocked when git cannot be asked.
    {
        let _unknown = pretend::git(&folder, Some("no tools"));
        let cancel_req = plan_revise::CardRequest { plan_id: "held_1".into(), message_id: Some("msg_held_1".into()), text: None };
        plan_revise::cancel(&state, &session, cancel_req).await.unwrap();
        assert_eq!(s.f.plan("held_1").await["status"], "CANCELLED");
    }

    // Real git starts the approved run; then after restart, recovery card still renders with "end" while forward actions are refused.
    s.approve(json!({})).await.unwrap();
    assert_eq!(runs_count().await, 1);
    s.restart("run_p").await;
    let run = s.stored("run_p").await;
    for (git, words) in cases {
        let _other = pretend::git(&folder, git);
        let shown_rec = recovery::inspect(&state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
        assert!(shown_rec["reason"].as_str().unwrap().contains(words), "inspect: {shown_rec}");
        assert_eq!(shown_rec["actions"], json!(["end"]), "inspect keeps end: {shown_rec}");
        for action in ["resume", "prepare", "reassign"] {
            let ask = if action == "reassign" {
                json!({
                    "action": action, "taskId": "a", "agentId": "kimi", "revision": run["revision"],
                    "expectedSha": run["candidateSha"], "idempotencyKey": action
                })
            } else {
                json!({
                    "action": action, "revision": run["revision"],
                    "expectedSha": run["candidateSha"], "idempotencyKey": action
                })
            };
            let refused = recovery_ops::confirm(&state, &session, "run_p", &ask).await.expect_err("confirmed");
            assert_eq!((refused.status.as_u16(), refused.code), (409, Some("RECOVERY_CONFLICT")), "{action}");
            assert!(refused.message.starts_with(words), "{action}: {}", refused.message);
        }
        assert_eq!(s.stored("run_p").await, run, "{words}");
    }
    // Cleanup ("end") works even when git cannot be asked.
    {
        let _unknown = pretend::git(&folder, Some("no tools"));
        let end = json!({ "action": "end", "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": "end" });
        recovery_ops::confirm(&state, &session, "run_p", &end).await.unwrap();
    }
    s.f.end().await;
}
