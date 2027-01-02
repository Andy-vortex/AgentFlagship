//! While positions are enforced, no member is started for a run its supervisor could not see through: lead (P1), review
//! (P2), rank above everybody who works on it (G2). At every way a run begins or goes on, and also when that is taken
//! from him between the click and the moment the run is registered. What asked for the run is still there afterwards, and
//! works once he has it back.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::mention::test_hook;
use super::position_accept_tests::{Env, LIMIT, has};
use super::stopping::Caller;
use super::{approve, complexity, intent, mention, plans, recovery, recovery_ops, runs, shown, take_back};
use crate::org;
use crate::org::supervise::{self, Needed};
use crate::repo;
use crate::server::Shared;

/// What the supervisor is without.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Lost {
    Nothing,
    Lead,
    Review,
    Rank,
}

const LOSSES: [Lost; 3] = [Lost::Lead, Lost::Review, Lost::Rank];

impl Lost {
    fn says(self) -> &'static str {
        match self {
            Lost::Nothing => unreachable!(),
            Lost::Lead => "没有派工：这一轮做完要由主控复核，而“CLAUDE”的职位“组长”不允许当主控。可以在“设置 → 团队 → 组织架构”里改。",
            Lost::Review => "没有派工：这一轮做完要由主控复核，而“CLAUDE”的职位“组长”不允许复核。可以在“设置 → 团队 → 组织架构”里改。",
            Lost::Rank => {
                "没有派工：这一轮做完要由主控复核，而“CLAUDE”职级没有高过这一轮所有干活的人，不能由他复核。可以在“设置 → 团队 → 组织架构”里改。"
            }
        }
    }

    fn code(self) -> &'static str {
        match self {
            Lost::Nothing => unreachable!(),
            Lost::Lead => "SUPERVISOR_NOT_PERMITTED",
            Lost::Review => "REVIEW_NOT_PERMITTED",
            Lost::Rank => "REVIEW_RANK",
        }
    }
}

/// claude leads from the second rank and codex works from the fifth, with the rule on that the reviewer ranks higher.
pub(super) async fn organize(state: &Shared, enforced: bool, lost: Lost) {
    let grants = |lead: bool, review: bool| {
        json!({"canSupervise": lead, "canReview": review, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
            "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
            "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null})
    };
    let position = |i: usize, name: &str, rank: i64, grants: Value| {
        json!({"id": format!("pos_{i:016}"), "name": name, "rank": rank, "badge": "teal", "grants": grants,
            "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": i})
    };
    let seat = |i: usize, id: &str| {
        json!({"agentId": id, "positionId": format!("pos_{i:016}"), "departmentId": null, "reportsTo": null, "personalDuty": "",
            "limits": {}})
    };
    let lead_rank = if lost == Lost::Rank { 5 } else { 2 };
    let draft = json!({"enforced": enforced, "rules": {"subtreeDispatch": false, "reviewerOutranks": true}, "departments": [],
        "positions": [position(0, "组长", lead_rank, grants(lost != Lost::Lead, lost != Lost::Review)),
            position(1, "员工", 5, grants(true, true)), position(2, "元老", 1, grants(true, true))],
        "members": [seat(0, "claude"), seat(1, "codex"), seat(2, "opencode")]});
    let draft: org::model::Draft = serde_json::from_value(draft).unwrap();
    let save = move |conn: &mut rusqlite::Connection| {
        let revision = org::store::load(conn)?.revision;
        assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
        Ok(())
    };
    state.db.call(save).await.unwrap();
}

const SPOIL: &str = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json));";
const MEND: &str = "UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was');";

fn task() -> Value {
    json!([{"id": "a1", "title": "a1", "role": "implement", "agentId": "codex", "agentName": "codex", "executionSpec": "写 a1.txt",
        "targetFiles": ["a1.txt"], "writeScope": ["a1.txt"], "acceptanceCriteria": ["有文件"], "dependsOn": []}])
}

/// A way to begin a run, or to go on with one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Entry {
    /// The button of a card.
    Approve,
    /// The same said in words, where nobody waits for the answer.
    Typed,
    Mention,
    Mcp,
    /// "Go on" on a recovery card.
    Resume,
    /// A plan of a session that asks for no approval.
    Itself,
}

pub(super) struct Case {
    pub(super) e: Env,
    pub(super) entry: Entry,
    /// The card the click is on.
    pub(super) card: (String, String),
    /// How many members were started before.
    pub(super) before: usize,
}

impl Case {
    pub(super) async fn new(entry: Entry) -> Case {
        let e = Env::new().await;
        organize(&e.state, true, Lost::Nothing).await;
        let sid = e.f.session_id.clone();
        let plan = json!({"planId": "p1", "status": "PENDING", "revisionCount": 0, "originMessageId": "u1", "originalGoal": "写文件",
            "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": task(), "graphVersion": 1,
            "thinkingLevel": "medium", "thinkingMode": "auto"});
        let carded = matches!(entry, Entry::Approve | Entry::Typed | Entry::Resume);
        e.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                     VALUES ('u1', ?, 'user', '用户', 'USER_TEXT', '写文件', '[]', 10)",
                    [&sid],
                )?;
                if carded {
                    conn.execute(
                        "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                         VALUES ('m1', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                        [&sid, &plan.to_string()],
                    )?;
                }
                let asks = i64::from(carded);
                Ok(conn.execute("UPDATE sessions SET require_plan_approval = ?, plan_status = 'IDLE' WHERE id = ?", (asks, &sid))?)
            })
            .await
            .unwrap();
        let mut case = Case { e, entry, card: ("p1".into(), "m1".into()), before: 0 };
        if entry == Entry::Resume {
            case.e.write_script(&[("a1", &["a1.txt"], 1)], "PASS");
            case.approve(Caller::Sync).await.unwrap();
            case.ended(&["INTERRUPTED"]).await;
            case.before = case.started();
            assert_eq!(case.before, 1, "one member failed, and its run waits in the recovery list");
        }
        case.e.write_script(&[("a1", &["a1.txt"], 0), ("direct", &["a1.txt"], 0), ("task_1", &["a1.txt"], 0)], "PASS");
        case
    }

    /// How many members were started since the kernel is there: what costs money.
    pub(super) fn started(&self) -> usize {
        let text = std::fs::read_to_string(self.e.f.root.join("stub-calls.log")).unwrap_or_default();
        let calls = text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
        calls.filter(|v| v["event"] == "argv" && v["role"] == "worker").count()
    }

    pub(super) async fn approve(&self, caller: Caller) -> Result<(), approve::Refusal> {
        let (sid, (plan, message)) = (&self.e.f.session_id, &self.card);
        let card = shown::plan_card(&self.e.state, sid, plan, Some(message), &json!({})).await.unwrap();
        let req = json!({"planId": plan, "messageId": message, "revisionCount": 0, "shown": card["digest"]});
        approve::approve_as(&self.e.state, sid, &req, caller).await
    }

    /// What the user, or the supervisor, does; the sentence and the code of a refusal.
    pub(super) async fn begin(&self) -> Result<(), (String, Option<&'static str>)> {
        let (state, sid) = (&self.e.state, self.e.f.session_id.clone());
        match self.entry {
            Entry::Approve => self.approve(Caller::Sync).await.map_err(|r| (r.message, r.code)),
            Entry::Typed => self.approve(Caller::Background).await.map_err(|r| (r.message, r.code)),
            Entry::Mention => {
                let id = sid.clone();
                let session = state.db.call(move |conn| repo::get_session(conn, &id)).await.unwrap().unwrap();
                let directive = intent::Directive {
                    clean_content: "写 a1.txt".into(),
                    target_agent_id: Some("codex".into()),
                    explicit_skill_name: None,
                    disable_prerequisites: true,
                    confirm_plan: false,
                    plan_only: false,
                    thinking_mode: "auto".into(),
                };
                let low = complexity::Assessment { mode: "auto".into(), level: complexity::Level::Low, reasons: vec![], score: 1 };
                mention::dispatch(state, &session, &directive, &low, vec![], "u1").await.map_err(|why| (why, None))
            }
            Entry::Mcp => {
                let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写 a1.txt", "target_files": ["a1.txt"]});
                crate::mcp::tools::dispatch_worker(state, &args, &sid).await.map(drop).map_err(|e| (e.message, e.code))
            }
            Entry::Resume => {
                let run = self.run().await;
                let seen = self.e.preview(&run).await;
                assert!(has(&seen, "resume"), "{seen}");
                let go = json!({"action": "resume", "revision": seen["revision"], "expectedSha": seen["expectedSha"],
                    "idempotencyKey": crate::util::uuid_prefix(12), "shown": seen["shown"]});
                let id = run["runId"].as_str().unwrap();
                recovery_ops::confirm(state, &sid, id, &go).await.map(drop).map_err(|e| (e.message, e.code))
            }
            Entry::Itself => {
                let tasks = task().as_array().unwrap().clone();
                plans::propose_for_test(state, &sid, "u1", tasks).await.map_err(|why| (why, None))
            }
        }
    }

    async fn runs(&self) -> Vec<Value> {
        self.e.state.db.call(|conn| repo::list_managed_runs(conn, None)).await.unwrap()
    }

    /// The one run there is.
    pub(super) async fn run(&self) -> Value {
        let runs = self.runs().await;
        assert_eq!(runs.len(), 1, "{runs:#?}");
        runs[0].clone()
    }

    async fn messages(&self) -> Vec<Value> {
        let sid = self.e.f.session_id.clone();
        self.e.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    pub(super) async fn ended(&self, phases: &[&str]) -> Value {
        let began = Instant::now();
        loop {
            let run = self.runs().await.into_iter().next().unwrap_or_default();
            let live = self.e.state.orchestrator.registry().run(run["runId"].as_str().unwrap_or_default());
            let over = live.is_none_or(|(_, ctl)| ctl.feedback.load(Ordering::SeqCst));
            if over && phases.contains(&run["phase"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(began.elapsed() < LIMIT, "{:?} did not reach {phases:?}: {run}", self.entry);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Nobody was started, nothing seems to be at work, and no task of it waits for somebody.
    async fn assert_nothing_begun(&self, what: &str) {
        assert_eq!(self.started(), self.before, "{what}: a member was started, and paid");
        assert!(self.e.state.orchestrator.registry().all().iter().all(|(_, c)| c.feedback.load(Ordering::SeqCst)), "{what}");
        let sid = self.e.f.session_id.clone();
        let asked = self.e.state.db.call(move |conn| Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_threads(conn, &sid)?)));
        let (session, threads) = asked.await.unwrap();
        assert!(!["EXECUTING", "PLANNING"].contains(&session["planStatus"].as_str().unwrap()), "{what}: {session}");
        let open = |t: &&Value| super::ACTIVE_THREAD_STATUSES.contains(&t["status"].as_str().unwrap_or_default());
        assert_eq!(threads.iter().filter(open).count(), 0, "{what}: {threads:#?}");
        for run in self.runs().await {
            let phase = run["phase"].as_str().unwrap_or_default();
            assert!(!["PREPARING", "RUNNING", "REVIEWING"].contains(&phase), "{what}: {run}");
        }
    }

    /// What asked for the run is as it was, or says itself why it waits. `late`: refused where the run is registered.
    async fn assert_still_there(&self, says: &str, late: bool, what: &str) {
        let messages = self.messages().await;
        let card = |id: &str| messages.iter().find(|m| m["id"] == id).unwrap()["planPayload"].clone();
        match self.entry {
            Entry::Approve | Entry::Typed => {
                let card = card("m1");
                assert_eq!((&card["status"], &card["runId"]), (&json!("PENDING"), &Value::Null), "{what}: {card}");
                if late {
                    assert_eq!(card[take_back::NOT_BEGUN]["why"], says, "{what}: {card}");
                    assert_eq!(self.run().await[take_back::NOT_BEGUN], true, "{what}");
                } else {
                    assert_eq!((self.runs().await.len(), card.get(take_back::NOT_BEGUN)), (0, None), "{what}");
                }
            }
            Entry::Mention => {
                let told = messages.iter().filter(|m| m["type"] == "SYSTEM_EVENT" && m["content"] == says).count();
                assert_eq!((self.runs().await.len(), told), (0, 1), "{what}: {messages:#?}");
            }
            Entry::Mcp => assert_eq!((self.runs().await.len(), messages.len()), (0, 1), "{what}: {messages:#?}"),
            Entry::Resume => {
                let run = self.run().await;
                assert_eq!((&run["phase"], run["cancelled"] == true), (&json!("INTERRUPTED"), false), "{what}: {run}");
                assert!(recovery::visible(&self.e.state, &run), "{what}: not in the recovery list any more: {run}");
                let seen = self.e.preview(&run).await;
                assert!(has(&seen, "resume") && has(&seen, "end"), "{what}: {seen}");
            }
            Entry::Itself if late => {
                let run = self.run().await;
                assert_eq!(run["phase"], "INTERRUPTED", "{what}: {run}");
                assert!(recovery::visible(&self.e.state, &run) && has(&self.e.preview(&run).await, "resume"), "{what}: {run}");
            }
            Entry::Itself => {
                let card = messages.iter().rfind(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap();
                assert_eq!((&card["planPayload"]["status"], self.runs().await.len()), (&json!("PENDING"), 0), "{what}: {card}");
                let told = messages.iter().filter(|m| m["type"] == "SYSTEM_EVENT" && m["content"].as_str().unwrap().ends_with(says));
                assert_eq!(told.count(), 1, "{what}: {messages:#?}");
            }
        }
    }

    /// The same once more, now that the supervisor may: it runs to its end, and every member is paid once.
    async fn works(mut self) {
        organize(&self.e.state, true, Lost::Nothing).await;
        if self.entry == Entry::Itself {
            // Its plan waits for the user by now: as a card, or as a run that was not begun.
            let card = self.messages().await.into_iter().rfind(|m| m["type"] == "PLAN_APPROVAL_CARD");
            match card {
                Some(card) => {
                    self.card = (card["planPayload"]["planId"].as_str().unwrap().into(), card["id"].as_str().unwrap().into());
                    self.entry = Entry::Approve;
                }
                None => self.entry = Entry::Resume,
            }
        }
        self.begin().await.unwrap_or_else(|why| panic!("{:?}: {why:?}", self.entry));
        let run = self.ended(&["PUBLISHED", "REVIEWED", "BLOCKED", "NEEDS_REWORK", "INTERRUPTED"]).await;
        assert_eq!((&run["review"]["passed"], self.started() - self.before), (&json!(true), 1), "{:?}: {run}", self.entry);
        // What a run without a plan ends as after that is not asked here: it has no yes to checks on record.
        match self.entry {
            Entry::Approve | Entry::Typed => assert_eq!(run["phase"], "PUBLISHED", "{run}"),
            Entry::Resume => assert_eq!(run["phase"], "REVIEWED", "{run}"),
            Entry::Mention | Entry::Mcp | Entry::Itself => {}
        }
        self.e.f.shutdown_current().await;
    }
}

/// Without each of the three the run is refused at once, by name; with all of them it runs.
async fn is_refused_at_once(entry: Entry) {
    let case = Case::new(entry).await;
    for lost in LOSSES {
        let what = format!("{entry:?} {lost:?}");
        organize(&case.e.state, true, lost).await;
        let begun = case.begin().await;
        case.assert_nothing_begun(&what).await;
        match entry {
            // Nobody asked for this one to begin now: it waits, and says why.
            Entry::Itself => assert_eq!(begun, Ok(()), "{what}"),
            Entry::Approve | Entry::Typed => assert_eq!(begun, Err((lost.says().into(), Some(lost.code()))), "{what}"),
            Entry::Mcp => assert_eq!(begun, Err((format!("{}（{}）", lost.says(), lost.code()), Some(lost.code()))), "{what}"),
            Entry::Mention => assert_eq!(begun, Err((lost.says().into(), None)), "{what}"),
            Entry::Resume => assert_eq!(begun, Err((lost.says().into(), Some("RECOVERY_CONFLICT"))), "{what}"),
        }
        case.assert_still_there(lost.says(), false, &what).await;
    }
    case.works().await;
}

/// The organization changes after everything that is asked before, right before the transaction that registers the run:
/// it is refused by what is so then.
async fn is_refused_in_the_window(entry: Entry) {
    let case = Case::new(entry).await;
    let losses = if entry == Entry::Itself { &LOSSES[1..2] } else { &LOSSES[..] }; // each of its plans is a run of its own
    for &lost in losses {
        let what = format!("{entry:?} {lost:?} in the window");
        organize(&case.e.state, true, Lost::Nothing).await;
        let reached = Arc::new(AtomicBool::new(false));
        let here = reached.clone();
        test_hook::arm(&format!("dispatch_before_first_write:{}", case.e.f.session_id), move |state| async move {
            organize(&state, true, lost).await;
            here.store(true, Ordering::SeqCst);
        });
        let (why, _) = case.begin().await.expect_err(&what);
        assert!(reached.load(Ordering::SeqCst), "{what}: the window was not reached");
        let reason = lost.says().trim_start_matches(supervise::NOT_GIVEN).trim_end_matches('。');
        assert!(why.contains(reason), "{what}: {why}");
        assert!(!why.contains("。。") && !why.contains("停止"), "{what}: {why}");
        case.assert_nothing_begun(&what).await;
        case.assert_still_there(lost.says(), true, &what).await;
    }
    case.works().await;
}

/// The same when the organization cannot be read at that moment: that is no permission.
async fn is_refused_where_it_cannot_be_read(entry: Entry) {
    let case = Case::new(entry).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", case.e.f.session_id), |state| async move {
        state.db.call(|conn| Ok(conn.execute_batch(SPOIL)?)).await.unwrap();
    });
    let (why, code) = case.begin().await.expect_err("nobody can say that he may");
    assert!(why.contains("组织架构") && !why.contains("不允许"), "{entry:?}: {why}");
    if entry == Entry::Mcp {
        assert_eq!(code, Some("ORG_UNREADABLE"));
    }
    case.assert_nothing_begun(&format!("{entry:?} unreadable")).await;
    case.e.sql(MEND).await;
    case.works().await;
}

macro_rules! at_every_entry {
    ($($name:ident: $entry:expr;)*) => {$(
        mod $name {
            use super::*;

            #[tokio::test(flavor = "multi_thread")]
            async fn a_supervisor_who_could_not_review_it_gets_nobody_started() {
                is_refused_at_once($entry).await;
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn what_is_taken_from_him_before_the_run_is_registered_counts() {
                is_refused_in_the_window($entry).await;
            }

            #[tokio::test(flavor = "multi_thread")]
            async fn an_organization_nobody_can_read_lets_nothing_begin() {
                is_refused_where_it_cannot_be_read($entry).await;
            }
        }
    )*};
}

at_every_entry! {
    approve_button: Entry::Approve;
    approve_typed: Entry::Typed;
    member_named: Entry::Mention;
    supervisors_tool: Entry::Mcp;
    recovery_resume: Entry::Resume;
    starts_itself: Entry::Itself;
}

/// Between the question and the write of the start nobody else can change the organization: another connection is turned
/// away. So a run begins under what was asked, never under something that was changed in between.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_changes_the_organization_between_the_question_and_the_start() {
    for entry in [Entry::Approve, Entry::Resume, Entry::Mention] {
        let case = Case::new(entry).await;
        let file = case.e.state.data_dir.join("history.db");
        let outcome = Arc::new(std::sync::Mutex::new(None));
        let slot = outcome.clone();
        test_hook::arm_sync(&format!("dispatch_before_save_run:{}", case.e.f.session_id), move || {
            let other = rusqlite::Connection::open(&file).unwrap();
            other.busy_timeout(Duration::ZERO).unwrap();
            let taken = other.execute("UPDATE org_positions SET grants_json = json_set(grants_json, '$.canReview', json('false'))", []);
            *slot.lock().unwrap() = Some(taken.map_err(|e| e.sqlite_error_code()));
        });
        case.works().await;
        assert_eq!(*outcome.lock().unwrap(), Some(Err(Some(rusqlite::ErrorCode::DatabaseBusy))), "{entry:?}");
    }
}

/// Somebody who would only take over, and whom the supervisor does not rank above, does not hold the run up: he is taken
/// off the list, so that he is not paid for what could not be reviewed.
#[tokio::test(flavor = "multi_thread")]
async fn who_ranks_too_high_to_be_reviewed_does_not_stand_in() {
    let case = Case::new(Entry::Approve).await;
    let (sid, state) = (case.e.f.session_id.clone(), case.e.state.clone());
    let on = |list: &Value, id: &str| list["a1"].as_array().unwrap().iter().any(|e| e["agentId"] == id);
    let card = shown::plan_card(&state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
    assert!(on(&card["routes"], "opencode"), "the case needs one: {card}");
    case.approve(Caller::Sync).await.unwrap();
    let run = case.ended(&["PUBLISHED", "BLOCKED", "INTERRUPTED"]).await;
    assert_eq!(run["phase"], "PUBLISHED", "{run}");
    assert!(on(&run["routes"], "codex") && !on(&run["routes"], "opencode"), "{}", run["routes"]);
    let mut case = case;
    case.e.f.shutdown_current().await;
}

/// One who would only take over is raised between the record and the registration: he is off the list of the run that
/// begins or goes on, in memory too, or the next time the run is stored would bring him back.
#[tokio::test(flavor = "multi_thread")]
async fn a_stand_in_who_is_raised_before_the_run_is_registered_is_off_its_list() {
    let ranked = |rank: i64| {
        format!("UPDATE org_positions SET rank = {rank} WHERE id = (SELECT position_id FROM org_members WHERE agent_id = 'opencode');")
    };
    for entry in [Entry::Approve, Entry::Resume] {
        let mut case = Case::new(entry).await;
        case.e.sql(ranked(5)).await;
        let raised = ranked(1);
        test_hook::arm(&format!("dispatch_before_first_write:{}", case.e.f.session_id), move |state| async move {
            let other = rusqlite::Connection::open(state.data_dir.join("history.db")).unwrap();
            assert_eq!(other.execute(&raised, []).unwrap(), 1);
        });
        case.begin().await.unwrap();
        let run = case.ended(&["PUBLISHED", "REVIEWED", "BLOCKED", "INTERRUPTED"]).await;
        let on = |id: &str| run["routes"]["a1"].as_array().unwrap().iter().any(|e| e["agentId"] == id);
        assert!(on("codex") && !on("opencode"), "{entry:?}: {}", run["routes"]);
        case.e.f.shutdown_current().await;
    }
}

/// For a run that goes on, everybody who worked on it counts, and what it began under: the review at its end asks both.
#[tokio::test(flavor = "multi_thread")]
async fn going_on_asks_what_the_review_will_ask() {
    let mut case = Case::new(Entry::Resume).await;
    let state = case.e.state.clone();
    let ask = async || {
        let st = state.clone();
        let asked = state.db.call(move |conn| {
            let (nobody, none) = (Map::new(), json!({}));
            let needed = Needed { supervisor: "claude", locked: &nobody, tasks: &[], routes: none };
            Ok(supervise::still_begins(&st, conn, "run_p1", needed).map(|lists| lists.is_some()).map_err(|e| (e.code, e.message)))
        });
        asked.await.unwrap()
    };
    assert_eq!(ask().await, Ok(true));
    // No task is left to do, and codex did one.
    organize(&state, true, Lost::Rank).await;
    assert_eq!(ask().await, Err((Some("REVIEW_RANK"), Lost::Rank.says().into())));
    organize(&state, false, Lost::Rank).await;
    assert_eq!(ask().await, Ok(false), "nothing is enforced");

    // Today he may, when it began he might not.
    organize(&state, true, Lost::Nothing).await;
    let mut run = case.run().await;
    let position = run["org"]["positions"].as_array_mut().unwrap().iter_mut().find(|p| p["name"] == "组长").unwrap();
    assert_eq!(position["grants"]["canReview"], true, "{position}");
    position["grants"]["canReview"] = json!(false);
    state.db.call(move |conn| runs::save_run(conn, "run_p1", &run)).await.unwrap();
    let (why, _) = case.begin().await.unwrap_err();
    assert!(why.contains("不允许复核") && why.contains("按开始时的规定算"), "{why}");
    case.assert_nothing_begun("began without").await;
    case.assert_still_there("", false, "began without").await;
    case.e.f.shutdown_current().await;
}

/// With the limits off nothing of this is asked, whatever is stored.
#[tokio::test(flavor = "multi_thread")]
async fn with_the_limits_off_everything_begins_as_before() {
    for entry in [Entry::Approve, Entry::Mention] {
        let mut case = Case::new(entry).await;
        organize(&case.e.state, false, Lost::Review).await;
        case.begin().await.unwrap();
        let run = case.ended(&["PUBLISHED", "REVIEWED", "BLOCKED", "INTERRUPTED"]).await;
        // The review was never asked about him, and nobody else was either.
        assert!(run["review"]["passed"] == true && case.started() == 1, "{entry:?}: {run}");
        case.e.f.shutdown_current().await;
    }
}
