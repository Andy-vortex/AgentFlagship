//! Runs whose review passed and whose result was then kept out of the project, by the way a run really ends
//! (`finish`): the user finds them in the recovery list, and one click lands what was paid for, once.

use super::super::super::{recovery, recovery_ops, still_allowed::hook};
use super::*;
use crate::local::publish::{BTN_END, BTN_PUBLISH};

/// What stops the result, and when.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    /// While the reviewer is asked: found by the questions right after the verdict.
    Review,
    /// With the lock of the project, or of the candidate, in hand.
    Lock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    Checks,
    Policy,
    Org,
    Position,
    Rank,
    Scope,
}

const WHYS: [Why; 6] = [Why::Checks, Why::Policy, Why::Org, Why::Position, Why::Rank, Why::Scope];

impl Why {
    fn change(self) -> Change {
        match self {
            Why::Checks => Box::new(revoke_checks),
            Why::Policy => Box::new(damaged_policy),
            Why::Org => Box::new(|conn| {
                conn.execute("UPDATE org_positions SET grants_json = json_object('was', json(grants_json))", []).unwrap();
            }),
            Why::Position => stored(led_by(json!({"canReview": false}))),
            Why::Rank => stored(ranks(3, 5, 2)),
            Why::Scope => Box::new(|conn| {
                conn.execute("UPDATE org_positions SET grants_json = json_set(grants_json, '$.writeScope', json('[\"docs/\"]'))", [])
                    .unwrap();
            }),
        }
    }

    fn ends_as(self) -> (&'static str, &'static str) {
        match self {
            Why::Checks => ("BLOCKED", "CHECK_PERMISSION"),
            Why::Policy | Why::Org => ("BLOCKED", "INSUFFICIENT_EVIDENCE"),
            Why::Position => ("BLOCKED", "REVIEW_NOT_PERMITTED"),
            Why::Rank => ("BLOCKED", "REVIEW_RANK"),
            Why::Scope => ("INTERRUPTED", position_limits::SCOPE_REFUSED),
        }
    }

    /// The card does not offer the click until this is put right. Positions bind members, not the user.
    fn binds_the_user(self) -> bool {
        matches!(self, Why::Checks | Why::Policy)
    }

    /// A click is refused until then: what the user is to be shown of positions with it cannot be read either.
    fn refuses_the_click(self) -> bool {
        self.binds_the_user() || self == Why::Org
    }

    /// Said on the card, and not said there.
    fn told(self) -> (&'static str, &'static str) {
        match self {
            Why::Checks => ("撤销", "读不出来"),
            Why::Policy => ("读不出来", "撤"),
            Why::Org => ("组织架构的数据读不出来", "撤"),
            Why::Position => ("不允许复核", "撤"),
            Why::Rank => ("职级没有高过", "撤"),
            Why::Scope => ("", "撤"),
        }
    }
}

impl Gate {
    /// The run is that of a plan which the user approved on its card, as every run is that merges by itself.
    async fn planned(mut self) -> Gate {
        let (session, tasks, thread) = (self.session.clone(), json!(self.run.tasks), self.thread.clone());
        self.change(Box::new(move |conn| {
            let plan = json!({"planId": "gate", "status": "APPROVED", "runId": RUN, "revisionCount": 0, "originalGoal": "写入文件",
                "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": tasks});
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m_gate', ?1, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?2, 10)",
                rusqlite::params![session, plan.to_string()],
            )
            .unwrap();
            let mut record = runs::get_run(conn, RUN).unwrap().unwrap();
            // As an approval stores it: with the routing of that moment.
            record["policy"] = store::read_policy_whole(conn).unwrap();
            for (key, value) in
                [("planId", json!("gate")), ("revisionCount", json!(0)), ("attachmentIds", json!([])), ("disablePrerequisites", json!(true))]
            {
                record[key] = value;
            }
            runs::save_run(conn, RUN, &record).unwrap();
            runs::update_thread(conn, &thread, &json!({"receipt": {"status": "PASSED"}})).unwrap();
        }))
        .await;
        self.run.disable_prerequisites = true;
        self.run.policy = self.state.db.call(|conn| store::read_policy_whole(conn)).await.unwrap();
        self.change(stored(led_by(json!({})))).await;
        self
    }

    async fn stopped_by(&self, why: Why, at: At) {
        match at {
            At::Review => self.during(why.change()),
            At::Lock if why == Why::Scope && self.user.is_none() => hook::before_scope(&self.run.workspace_key, RUN, why.change()),
            At::Lock => hook::before_ask(&self.run.workspace_key, RUN, why.change()),
        }
    }

    /// Ends as [`Gate::finish`] does, with everything left as it is then.
    async fn ends(self) -> Over {
        let Gate { dir, state, repo, user, session, base, sha, run, asked, server, address: _, events: _events, .. } = self;
        let key = run.workspace_key.clone();
        let policy = run.policy.clone();
        finish::finish(&state, Arc::new(tokio::sync::Mutex::new(run))).await;
        Over { _dir: dir, state, repo, user, session, base, sha, key, policy, asked, server }
    }
}

/// A run that has ended, and its user.
struct Over {
    _dir: TestDir,
    state: Shared,
    repo: PathBuf,
    user: Option<TestDir>,
    session: String,
    base: String,
    sha: String,
    key: String,
    policy: Value,
    asked: Arc<Mutex<Vec<String>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Over {
    async fn change(&self, change: Change) {
        change_in(&self.state, change).await;
    }

    async fn record(&self) -> Value {
        self.state.db.call(|conn| runs::get_run(conn, RUN)).await.unwrap().unwrap()
    }

    /// The card in the recovery list, when there is one.
    async fn card(&self) -> Option<Value> {
        let sid = self.session.clone();
        let session = self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
        let mut all = recovery::previews(&self.state, &session, &[self.record().await]).await.map_err(|e| e.message).unwrap();
        assert!(all.len() < 2);
        all.pop()
    }

    async fn click(&self, action: &str, key: &str) -> Result<Value, String> {
        let card = self.card().await.expect("no card");
        let mut request =
            json!({"action": action, "revision": card["revision"], "expectedSha": card["expectedSha"], "idempotencyKey": key});
        if action == "publish" && card["shown"].is_string() {
            request["shown"] = card["shown"].clone();
        }
        let click = || recovery_ops::confirm(&self.state, &self.session, RUN, &request);
        let done = click().await.map_err(|e| e.message)?;
        // The same click once more, as a browser may send it, does nothing.
        assert_eq!(click().await.map_err(|e| e.message)?, json!({"ok": true, "duplicate": true}));
        Ok(done)
    }

    async fn restore(&self, why: Why) {
        let policy = self.policy.clone();
        self.change(Box::new(move |conn| {
            if why == Why::Policy {
                conn.execute("DELETE FROM app_settings WHERE key = ?1", [super::super::super::routing::POLICY_KEY]).unwrap();
            }
            if why == Why::Org {
                conn.execute("UPDATE org_positions SET grants_json = json_extract(grants_json, '$.was')", []).unwrap();
            }
            store::save_policy(conn, &policy).unwrap();
        }))
        .await;
    }

    async fn restart(&self) {
        crate::local::settle::recover_all(&self.state.data_dir, &self.state.db).await.unwrap();
        self.state.db.call(runs::recover).await.unwrap();
        recovery_ops::reconcile(&self.state).await;
    }

    /// Every file of the project the user works in, and where its branch is.
    async fn project(&self) -> (Vec<(PathBuf, Vec<u8>)>, String) {
        let root: &Path = self.user.as_ref().map_or(&self.repo, |user| user);
        let of_git = |path: &Path| path.components().any(|part| part.as_os_str() == ".git");
        let all = files(root).into_iter().filter(|(path, ..)| !of_git(path)).map(|(path, bytes, _)| (path, bytes)).collect();
        (all, git(&self.repo, &["rev-parse", "main"]).await)
    }

    async fn assert_landed(&self, label: &str) {
        let (all, head) = self.project().await;
        assert_eq!(head, self.sha, "{label}: not at the candidate");
        let new: Vec<&[u8]> = all.iter().filter(|(path, _)| path.ends_with("new.txt")).map(|(_, bytes)| &bytes[..]).collect();
        assert_eq!(new, [b"delivered\n"], "{label}");
        let record = self.record().await;
        assert_eq!((&record["phase"], &record["settled"]), (&json!("PUBLISHED"), &json!(true)), "{label}: {record}");
        assert_eq!(self.asked.lock().unwrap().len(), 1, "{label}: reviewed again");
        assert!(self.card().await.is_none(), "{label}: still in the list");
    }

    async fn close(self) {
        self.server.abort();
        let candidate = self.record().await["candidatePath"].as_str().map(PathBuf::from);
        if let Some(dir) = candidate.as_deref().and_then(Path::parent).filter(|dir| dir.exists()) {
            std::fs::remove_dir_all(dir).unwrap();
        }
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
    }
}

async fn gate(local: bool) -> Gate {
    let gate = if local { Gate::local(BOSS).await } else { Gate::new(BOSS).await };
    gate.planned().await
}

async fn every_reason(local: bool, whys: &[Why]) {
    for &why in whys {
        for at in [At::Review, At::Lock] {
            let label = format!("local={local} {why:?} {at:?}");
            let g = gate(local).await;
            g.stopped_by(why, at).await;
            let over = g.ends().await;
            let record = over.record().await;
            assert_eq!((record["phase"].as_str().unwrap(), record["blockReason"].as_str().unwrap()), why.ends_as(), "{label}: {record}");
            assert_eq!(record["review"]["passed"], true, "{label}");
            assert!(Path::new(record["candidatePath"].as_str().unwrap()).is_dir(), "{label}: the candidate is gone");
            let before = over.project().await;
            assert_eq!(before.1, over.base, "{label}: merged");
            assert!(!before.0.iter().any(|(path, _)| path.ends_with("new.txt")), "{label}: written");
            assert!(recovery::undecided(&record), "{label}: nobody waits for it");
            let summary = record["summary"].as_str().unwrap();
            assert!(!summary.contains("重新发起"), "{label}: {summary}");
            let button = if local { BTN_PUBLISH } else { recovery::BTN_MERGE };
            if why != Why::Scope {
                assert!(summary.contains(&format!("在恢复区点“{button}”")) && summary.contains(BTN_END), "{label}: {summary}");
            }

            // Both before and after a restart.
            for again in [false, true] {
                if again {
                    over.restart().await;
                }
                let card = over.card().await.unwrap_or_else(|| panic!("{label}: not in the list (restart: {again})"));
                let reason = card["reason"].as_str().unwrap();
                let (told, not) = why.told();
                assert!(reason.contains(told) && !reason.contains(not), "{label}: {reason}");
                assert!(!reason.contains("重新审批") && !reason.contains("重新发起"), "{label}: {reason}");
                let offered = if why.binds_the_user() { json!(["end"]) } else { json!(["end", "publish"]) };
                assert_eq!(card["actions"], offered, "{label}: {card}");
                if why.refuses_the_click() {
                    let refused = over.click("publish", &format!("early-{again}")).await.expect_err("landed without the grant");
                    assert!(refused.contains(told) && !refused.contains(not), "{label}: {refused}");
                    assert_eq!(over.project().await, before, "{label}: something was touched");
                }
            }

            if why.refuses_the_click() {
                over.restore(why).await;
                let card = over.card().await.unwrap();
                assert_eq!(card["actions"], json!(["end", "publish"]), "{label}: {card}");
                assert!(card["reason"].as_str().unwrap().contains("当时的情况"), "{label}: told as if it still were so: {card}");
            }
            over.click("publish", "land").await.unwrap_or_else(|e| panic!("{label}: {e}"));
            over.assert_landed(&label).await;
            over.close().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_of_a_local_folder_stopped_by_a_grant_is_landed_by_one_click() {
    every_reason(true, &WHYS[..3]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_of_a_local_folder_stopped_by_a_position_is_landed_by_one_click() {
    every_reason(true, &WHYS[3..]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_of_a_git_project_stopped_by_a_grant_is_landed_by_one_click() {
    every_reason(false, &WHYS[..3]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_of_a_git_project_stopped_by_a_position_is_landed_by_one_click() {
    every_reason(false, &WHYS[3..]).await;
}

/// The grant is there when the card is shown and claimed, and gone once the lock is.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_refused_under_the_lock_can_be_made_again() {
    for local in [true, false] {
        for (why, word) in [(Why::Checks, "撤掉"), (Why::Policy, "读不出来")] {
            let label = format!("local={local} {why:?}");
            let g = gate(local).await;
            g.stopped_by(Why::Position, At::Lock).await;
            let over = g.ends().await;
            let before = over.project().await;
            hook::before_ask(&over.key, RUN, why.change());
            let refused = over.click("publish", "first").await.expect_err("landed");
            assert!(refused.contains(word), "{label}: {refused}");
            assert_eq!(over.project().await, before, "{label}: something was touched");
            for again in [false, true] {
                if again {
                    over.restart().await;
                }
                let card = over.card().await.unwrap_or_else(|| panic!("{label}: lost after the refused click (restart: {again})"));
                assert_eq!(card["actions"], json!(["end"]), "{label}: {card}");
            }
            over.restore(why).await;
            over.click("publish", "second").await.unwrap_or_else(|e| panic!("{label}: {e}"));
            over.assert_landed(&label).await;
            over.close().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_that_is_not_wanted_can_be_given_up() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Checks, At::Lock).await;
        let over = g.ends().await;
        let before = over.project().await;
        over.click("end", "end").await.unwrap();
        assert_eq!((over.record().await["phase"].as_str(), over.card().await), (Some("ENDED"), None));
        assert_eq!(over.project().await, before);
        assert!(!recovery::undecided(&over.record().await));
        over.close().await;
    }
}

/// What there is nothing to decide about stays out of the list and holds no folder.
#[tokio::test(flavor = "multi_thread")]
async fn what_has_no_passed_candidate_is_as_it_was() {
    let g = gate(true).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    let passed = over.record().await;
    let is_waiting = |run: &Value| (recovery::visible(&over.state, run), recovery::undecided(run));
    assert_eq!(is_waiting(&passed), (true, true));
    for (what, key, value) in [
        ("cancelled", "cancelled", json!(true)),
        ("another reason", "blockReason", json!("INCOMPLETE_DIFF")),
        ("no plan", "planId", Value::Null),
        ("never to be merged by itself", "allowAutoPublish", json!(false)),
        ("reviewed another commit", "review", json!({"sha": over.base, "passed": true, "checks": ["test"]})),
        ("the candidate's folder is gone", "candidatePath", json!(over.repo.join("no/such/folder").to_string_lossy())),
    ] {
        let mut run = passed.clone();
        run[key] = value;
        assert_eq!(is_waiting(&run), (false, false), "{what}");
    }
    over.close().await;
}

/// Without a plan there is no way on in the list: the candidate is put away as ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_a_plan_leaves_no_folder_behind() {
    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    let record = over.record().await;
    assert_eq!(record["phase"], "BLOCKED");
    assert!(!Path::new(record["candidatePath"].as_str().unwrap()).exists() && over.card().await.is_none(), "{record}");
    assert!(record["summary"].as_str().unwrap().contains("再重新发起"), "{record}");
    over.close().await;
}

#[path = "accr6b2r_tests.rs"]
mod accr6b2r;

#[path = "kept_for_its_user_tests.rs"]
mod kept_for_its_user;
