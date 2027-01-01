//! ACCR6B2R: an independent attack on what "a passed result that was kept out is in the recovery list, with the button
//! that lands it" lets out, and on the pause of a half-written write-back beside other journals.
//! Every project is made in a temporary folder, and every run of the first part ends by `finish::finish`.

use super::*;
use crate::local::journal::{self, OpKind, OpStatus, Phase as Step};
use crate::local::writeback::{CrashPoint, TestHooks};
use crate::local::{jobs, routes, settle};
use crate::orchestrator::local_publish_tests::{RUN as PLAN_A, contents, three};
use crate::orchestrator::local_run_tests::Fixture;
use crate::orchestrator::local_settle_tests::cut;
use crate::orchestrator::managed::{RunCtl, RunRef};
use crate::orchestrator::{control, shown};

// ---- the run, as the registry has it while it works ----

/// What [`Gate::ends`] does, for a run that a stop of its session finds.
fn live(g: Gate) -> (RunRef, Arc<RunCtl>, Over, Arc<Mutex<String>>) {
    let Gate { dir, state, repo, user, session, base, sha, run, asked, server, answer, _abort: abort, .. } = g;
    let (key, policy) = (run.workspace_key.clone(), run.policy.clone());
    let run: RunRef = Arc::new(tokio::sync::Mutex::new(run));
    let ctl = state.orchestrator.registry().insert(run.clone(), |order| RunCtl::new(RUN, &session, abort, order)).unwrap();
    (run, ctl, Over { _dir: dir, state, repo, user, session, base, sha, key, policy, asked, server }, answer)
}

impl Over {
    /// A click that somebody sends without a card: the list would not have offered it.
    async fn click_blind(&self, action: &str, key: &str) -> Result<Value, String> {
        let run = self.record().await;
        let mut request = json!({"action": action, "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": key});
        if action == "publish" {
            request["shown"] = self.card().await.map_or(Value::Null, |card| card["shown"].clone());
            if request["shown"].is_null() {
                request.as_object_mut().unwrap().remove("shown");
            }
        }
        recovery_ops::confirm(&self.state, &self.session, RUN, &request).await.map_err(|e| e.message)
    }

    async fn store(&self, change: impl FnOnce(&mut Value) + Send + 'static) {
        self.change(Box::new(move |conn| {
            let mut run = runs::get_run(conn, RUN).unwrap().unwrap();
            change(&mut run);
            runs::save_run(conn, RUN, &run).unwrap();
        }))
        .await;
    }

    /// Nobody is offered anything of it, and nothing lands however it is asked for.
    async fn assert_out_of_reach(&self, label: &str) {
        let before = self.project().await;
        assert_eq!(before.1, self.base, "{label}: landed");
        for again in [false, true] {
            if again {
                self.restart().await;
            }
            let run = self.record().await;
            assert!(self.card().await.is_none(), "{label}: in the list (restart: {again}): {run}");
            assert!(!recovery::visible(&self.state, &run) && !recovery::undecided(&run), "{label}: {run}");
            self.click_blind("publish", &format!("blind-{again}")).await.expect_err("landed what the user had stopped");
            assert_eq!(self.project().await, before, "{label}: something was touched");
        }
    }
}

fn plan(change: impl Fn(&mut Value) + Send + 'static) -> Change {
    Box::new(move |conn| {
        let text: String = conn.query_row("SELECT plan_payload_json FROM messages WHERE id = 'm_gate'", [], |r| r.get(0)).unwrap();
        let mut plan: Value = serde_json::from_str(&text).unwrap();
        change(&mut plan);
        conn.execute("UPDATE messages SET plan_payload_json = ?1 WHERE id = 'm_gate'", [plan.to_string()]).unwrap();
    })
}

// ---- the supplement and question 1: what the user stopped ----

/// The user's "stop" while the reviewer is asked, with and without a grant taken back at the same moment.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_the_review_leaves_nothing_to_land() {
    for local in [true, false] {
        for revoked in [true, false] {
            let label = format!("local={local} revoked={revoked}");
            let g = gate(local).await;
            let (asked, reached) = tokio::sync::oneshot::channel();
            g.during(Box::new(move |conn| {
                if revoked {
                    revoke_checks(conn);
                }
                asked.send(()).unwrap();
            }));
            let (run, _ctl, over, answer) = live(g);
            // The answer of the reviewer waits until the stop is over.
            let (locked, is_locked) = tokio::sync::oneshot::channel();
            let (let_go, wait) = std::sync::mpsc::channel::<()>();
            let keeper = std::thread::spawn(move || {
                let kept = answer.lock().unwrap();
                locked.send(()).unwrap();
                let _ = wait.recv();
                drop(kept);
            });
            is_locked.await.unwrap();
            let stop = async {
                reached.await.unwrap();
                control::stop_session(&over.state, &over.session).await.map_err(|e| e.message).unwrap();
                let_go.send(()).unwrap();
            };
            tokio::join!(finish::finish(&over.state, run), stop);
            keeper.join().unwrap();
            let record = over.record().await;
            assert_eq!((&record["phase"], &record["cancelled"]), (&json!("INTERRUPTED"), &json!(true)), "{label}: {record}");
            over.assert_out_of_reach(&label).await;
            over.close().await;
        }
    }
}

/// The same between the verdict and the landing: with the lock in hand, before the last question.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_under_the_lock_leaves_nothing_to_land() {
    for local in [true, false] {
        for revoked in [true, false] {
            let label = format!("local={local} revoked={revoked}");
            let (run, ctl, over, _) = live(gate(local).await);
            hook::before_ask(&over.key, RUN, move |conn| {
                if revoked {
                    revoke_checks(conn);
                }
                // What `stop_session` does first.
                ctl.stops.stop();
                let _ = ctl.abort.send(true);
            });
            finish::finish(&over.state, run).await;
            let record = over.record().await;
            assert_eq!(record["review"]["passed"], true, "{label}: {record}");
            if !local && !revoked {
                // The merge had begun by then: such a stop is told that it came too late, and the result is in.
                over.assert_landed(&label).await;
                over.close().await;
                continue;
            }
            assert_eq!((&record["phase"], &record["cancelled"]), (&json!("INTERRUPTED"), &json!(true)), "{label}: {record}");
            over.assert_out_of_reach(&label).await;
            over.close().await;
        }
    }
}

/// A stop that comes after the run has ended blocked finds nothing at work: the result stays the user's to decide. Given
/// up, it is gone for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_the_end_changes_nothing_and_an_end_is_final() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Checks, At::Lock).await;
        let (run, _ctl, over, _) = live(g);
        finish::finish(&over.state, run).await;
        let before = over.record().await;
        assert_eq!(before["phase"], "BLOCKED");
        control::stop_session(&over.state, &over.session).await.map_err(|e| e.message).unwrap();
        let after = over.record().await;
        assert_eq!((&after["phase"], &after["cancelled"]), (&before["phase"], &before["cancelled"]), "local={local}");
        assert!(over.card().await.is_some(), "local={local}: the stop took away what was paid for");
        over.restore(Why::Checks).await;
        over.click("end", "end").await.unwrap();
        let run = over.record().await;
        assert_eq!((&run["phase"], &run["cancelled"]), (&json!("ENDED"), &json!(true)), "{run}");
        over.assert_out_of_reach(&format!("ended, local={local}")).await;
        over.close().await;
    }
}

/// The condition itself: `finish::report` keeps a candidate by it alone, without the other looks at `cancelled`.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_is_never_one_that_waits_blocked() {
    let g = gate(true).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    let mut run = over.record().await;
    assert!(recovery::blocked_after_review(&run));
    run["cancelled"] = json!(true);
    assert!(!recovery::blocked_after_review(&run));
    // One of whose tasks the user ended is not the plan they agreed to any more.
    let mut run = over.record().await;
    run["endedTasks"] = json!(["t1"]);
    assert!(!recovery::blocked_after_review(&run));
    for key in ["candidateBranch", "candidatePath"] {
        let mut run = over.record().await;
        run[key] = json!("");
        assert!(!recovery::blocked_after_review(&run), "{key}");
    }
    over.close().await;
}

// ---- question 1: another candidate, an old verdict, another plan ----

/// A verdict of an earlier round on the same commit does not speak for a round that was blocked before it asked anybody.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_verdict_does_not_open_the_list() {
    for local in [true, false] {
        // What a passed round leaves in the record.
        let g = gate(local).await;
        g.stopped_by(Why::Checks, At::Lock).await;
        let first = g.ends().await;
        let passed = first.record().await;
        first.close().await;

        let mut g = gate(local).await;
        let mut review = passed["review"].clone();
        review["sha"] = json!(g.sha);
        g.run.evidence.insert("review".into(), review);
        for (key, kept) in [("quality", passed["quality"].clone()), ("coverage", passed["coverage"].clone())] {
            let mut kept = kept;
            kept["sha"] = json!(g.sha);
            g.run.evidence.insert(key.into(), kept);
        }
        g.change(Box::new(revoke_checks)).await;
        let over = g.ends().await;
        let record = over.record().await;
        assert_eq!((&record["phase"], &record["blockReason"]), (&json!("BLOCKED"), &json!("CHECK_PERMISSION")), "{record}");
        assert!(over.asked.lock().unwrap().is_empty(), "asked");
        over.restore(Why::Checks).await;
        let card = over.card().await;
        let offered = card.as_ref().map(|c| c["actions"].clone());
        assert!(!offered.is_some_and(|a| a.as_array().unwrap().contains(&json!("publish"))), "local={local}: {card:?}");
        over.click_blind("publish", "old").await.expect_err("landed by an old verdict");
        assert_eq!(over.project().await.1, over.base);
        over.close().await;
    }
}

/// What is done to the candidate after its review keeps it out, whatever it is, and nothing else is touched.
#[tokio::test(flavor = "multi_thread")]
async fn a_candidate_that_is_not_the_reviewed_one_never_lands() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Checks, At::Lock).await;
        let over = g.ends().await;
        over.restore(Why::Checks).await;
        let (before, record) = (over.project().await, over.record().await);
        let at = PathBuf::from(record["candidatePath"].as_str().unwrap());
        let branch = record["candidateBranch"].as_str().unwrap().to_string();
        let refused = async |what: &str| {
            let card = over.card().await;
            let reason = card.as_ref().map(|c| (c["actions"].clone(), c["reason"].clone()));
            let told = over.click_blind("publish", what).await.expect_err(what);
            eprintln!("Q1b local={local} {what}: card={reason:?} click={told}");
            assert_eq!(over.project().await, before, "local={local} {what}: something was touched");
            assert_eq!(over.record().await["phase"], "BLOCKED", "local={local} {what}");
        };

        std::fs::write(at.join("new.txt"), "changed after the review\n").unwrap();
        refused("an edit").await;
        std::fs::write(at.join("new.txt"), "delivered\n").unwrap();
        std::fs::write(at.join("more.txt"), "not reviewed\n").unwrap();
        refused("a new file").await;
        git(&at, &["add", "-A"]).await;
        git(&at, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "after"]).await;
        refused("a commit on it").await;
        git(&at, &["reset", "-q", "--hard", &over.sha]).await;
        git(&at, &["checkout", "-q", "-b", "elsewhere"]).await;
        refused("another branch").await;
        git(&at, &["checkout", "-q", &branch]).await;

        // A folder nobody can ask about: `try_exists` is an error for it.
        let odd = format!("{}\0", at.to_string_lossy());
        assert!(Path::new(&odd).try_exists().is_err());
        over.store(move |run| run["candidatePath"] = json!(odd)).await;
        refused("a folder that cannot be asked about").await;
        let whole = at.to_string_lossy().into_owned();
        over.store(move |run| run["candidatePath"] = json!(whole)).await;

        over.click("publish", "land").await.unwrap_or_else(|e| panic!("local={local}: {e}"));
        over.assert_landed(&format!("local={local}")).await;
        over.close().await;
    }
}

/// The yes was to the plan as it was then. And what is put right again lands by a click only, never by itself.
#[tokio::test(flavor = "multi_thread")]
async fn another_plan_is_no_yes_and_nothing_lands_without_a_click() {
    for local in [true, false] {
        let mut g = gate(local).await;
        // Begun without a click of the user's, as an unattended start is.
        g.run.evidence.remove("userApproved");
        g.stopped_by(Why::Checks, At::Review).await;
        let over = g.ends().await;
        assert_eq!(over.record().await["phase"], "BLOCKED");
        over.restore(Why::Checks).await;
        let before = over.project().await;
        over.restart().await;
        over.restart().await;
        assert_eq!(over.project().await, before, "local={local}: landed by itself");

        for (what, field, value, was) in [
            ("revised", "revisionCount", json!(1), json!(0)),
            ("waits again", "status", json!("PENDING"), json!("APPROVED")),
            ("rejected", "status", json!("REJECTED"), json!("APPROVED")),
            ("of another run", "runId", json!("run_other"), json!(RUN)),
        ] {
            over.change(plan(move |plan| plan[field] = value.clone())).await;
            let card = over.card().await.expect("no card");
            assert!(!card["actions"].as_array().unwrap().contains(&json!("publish")), "local={local} {what}: {card}");
            let told = over.click_blind("publish", what).await.expect_err(what);
            eprintln!("Q1c local={local} {what}: {told}");
            assert_eq!(over.project().await, before, "local={local} {what}");
            over.change(plan(move |plan| plan[field] = was.clone())).await;
        }
        over.click("publish", "land").await.unwrap_or_else(|e| panic!("local={local}: {e}"));
        over.assert_landed(&format!("local={local}")).await;
        over.close().await;
    }
}

/// Two clicks at once, and one more when it is over: it lands once.
#[tokio::test(flavor = "multi_thread")]
async fn two_clicks_land_once() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Position, At::Lock).await;
        let over = g.ends().await;
        let card = over.card().await.unwrap();
        let request = |key: &str| {
            let mut one =
                json!({"action": "publish", "revision": card["revision"], "expectedSha": card["expectedSha"], "idempotencyKey": key});
            if card["shown"].is_string() {
                one["shown"] = card["shown"].clone();
            }
            one
        };
        let (one, two) = (request("one"), request("two"));
        let both = tokio::join!(
            recovery_ops::confirm(&over.state, &over.session, RUN, &one),
            recovery_ops::confirm(&over.state, &over.session, RUN, &two)
        );
        assert_eq!([both.0.is_ok(), both.1.is_ok()].iter().filter(|ok| **ok).count(), 1, "local={local}");
        over.assert_landed(&format!("local={local}")).await;
        let (landed, record) = (over.project().await, over.record().await);
        over.click_blind("publish", "three").await.expect_err("landed again");
        over.restart().await;
        over.click_blind("publish", "four").await.expect_err("landed again after a restart");
        assert_eq!((over.project().await, &over.record().await["writeBack"]), (landed, &record["writeBack"]), "local={local}");
        over.close().await;
    }
}

// ---- question 2: the leave to run the project's commands ----

/// The user takes back the leave to run the commands. The click lands all the same: what it lands was checked while the
/// leave stood, and nothing is run for it any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_after_the_commands_were_taken_back_runs_none_of_them() {
    for local in [true, false] {
        for at in [At::Review, At::Lock] {
            let label = format!("local={local} {at:?}");
            let g = gate(local).await;
            match at {
                At::Review => g.during(Box::new(revoke_commands)),
                At::Lock => hook::before_ask(&g.run.workspace_key, RUN, revoke_commands),
            }
            let over = g.ends().await;
            let record = over.record().await;
            assert_eq!((&record["phase"], &record["blockReason"]), (&json!("BLOCKED"), &json!("CHECK_PERMISSION")), "{label}: {record}");
            let card = over.card().await.unwrap();
            eprintln!("Q2 {label}: actions={} reason={} summary={}", card["actions"], card["reason"], record["summary"]);
            assert_eq!(card["actions"], json!(["end", "publish"]), "{label}");
            let checked = record["preflight"]["results"].clone();
            // Would a check run again, it would say so here.
            let root = PathBuf::from(record["candidatePath"].as_str().unwrap());
            assert!(root.join("check.cjs").is_file());
            over.click("publish", "land").await.unwrap_or_else(|e| panic!("{label}: {e}"));
            over.assert_landed(&label).await;
            let after = over.record().await;
            assert_eq!(after["preflight"]["results"], checked, "{label}: checked again");
            let waiting = over.state.db.call(|conn| consent::list_requests(conn, None)).await.unwrap();
            assert!(waiting.iter().all(|one| one["status"] != "approved"), "{label}: the click gave the leave back");
            over.close().await;
        }
    }
}

// ---- question 3: the folder meanwhile ----

/// It holds the folder against a refresh, says so, and lets go of it once it is ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_result_holds_its_folder_until_it_is_decided() {
    let g = gate(true).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    let project = work::find(&over.state, &over.key).await.unwrap().unwrap();
    let held = work::claim(&over.state, &project, false).await.expect_err("refreshed").message;
    assert!(held.contains("在等你决定") && held.contains("恢复区") && held.contains("结束"), "{held}");
    assert!(over.card().await.unwrap()["actions"].as_array().unwrap().contains(&json!("end")), "told to end what cannot be ended");
    let run = over.record().await;
    over.click("end", "end").await.unwrap();
    drop(work::claim(&over.state, &project, false).await.map_err(|e| e.message).expect("still held"));
    let refs = git(&over.repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).await;
    let path = Path::new(run["candidatePath"].as_str().unwrap());
    let journals = std::fs::read_dir(over.repo.parent().unwrap().join("journal")).map_or(0, |all| all.count());
    eprintln!("Q3 after the end: folder there={} journals={journals}\n{refs}", path.exists());
    assert!(refs.contains(run["candidateBranch"].as_str().unwrap()), "the paid result is gone: {refs}");
    assert_eq!(journals, 0);
    over.close().await;
}

/// The project went on meanwhile: the old card covers nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_card_covers_nothing_new() {
    // The user made the same file in their folder.
    let g = gate(true).await;
    g.stopped_by(Why::Position, At::Lock).await;
    let over = g.ends().await;
    let mine = over.user.as_ref().unwrap().join("new.txt");
    std::fs::write(&mine, "mine\n").unwrap();
    let before = over.project().await;
    let told = over.click("publish", "old").await.expect_err("written over");
    eprintln!("Q3 local: {told}");
    assert_eq!(over.project().await, before);
    over.restart().await;
    assert_eq!(over.project().await, before, "written over by a start");
    std::fs::remove_file(&mine).unwrap();
    over.click("publish", "again").await.unwrap();
    over.assert_landed("local").await;
    over.close().await;

    // The branch has another commit.
    let g = gate(false).await;
    g.stopped_by(Why::Position, At::Lock).await;
    let over = g.ends().await;
    std::fs::write(over.repo.join("new.txt"), "mine\n").unwrap();
    git(&over.repo, &["add", "new.txt"]).await;
    git(&over.repo, &["commit", "-q", "-m", "mine"]).await;
    let before = over.project().await;
    let told = over.click_blind("publish", "old").await.expect_err("merged over");
    eprintln!("Q3 git: {told} / {:?}", over.card().await.map(|c| (c["actions"].clone(), c["reason"].clone())));
    assert_eq!(over.project().await, before);
    over.close().await;
}

// ---- question 4: the words ----

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_route_is_told_as_that_and_can_be_changed_back() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Position, At::Lock).await;
        let over = g.ends().await;
        let mut policy = over.policy.clone();
        policy["maxTokensPerModel"] = json!(4242);
        over.change(Box::new(move |conn| {
            store::save_policy(conn, &policy).unwrap();
        }))
        .await;
        let card = over.card().await.unwrap();
        let reason = card["reason"].as_str().unwrap();
        eprintln!("Q4 local={local}: {reason}");
        assert!(reason.contains("路由策略已变化。") && !reason.contains("重新审批") && !reason.contains("撤销"), "{reason}");
        assert_eq!(card["actions"], json!(["end"]));
        over.restore(Why::Checks).await;
        over.click("publish", "land").await.unwrap_or_else(|e| panic!("local={local}: {e}"));
        over.assert_landed(&format!("local={local}")).await;
        over.close().await;
    }
}

// ---- questions 5 and 6: journals beside the one that is paused ----

type Bytes = Vec<(String, Vec<u8>)>;

/// One of three files is written, and the grant is gone.
struct Half {
    f: Fixture,
    before: Bytes,
    half: Bytes,
    id: String,
    journals: PathBuf,
}

const BESIDE: &str = "同伴.txt";

impl Half {
    async fn new(label: &str) -> Half {
        Half::cut_at(label, 0).await
    }

    /// Cut off after the file `k` of: one taken away, one that is new, one that is changed.
    async fn cut_at(label: &str, k: usize) -> Half {
        let f = Fixture::new(label).await;
        f.delivered(three).await;
        let before = contents(&f.user);
        f.faults(cut(CrashPoint::AfterOp(k)));
        let _ = f.click("publish").await.unwrap_err();
        f.faults(TestHooks::default());
        let half = contents(&f.user);
        assert_ne!(half, before);
        let id = f.run(PLAN_A).await.unwrap()["writeBack"]["id"].as_str().unwrap().to_string();
        let journals = f.mirror.parent().unwrap().join("journal");
        let h = Half { f, before, half, id, journals };
        h.grant(json!([])).await;
        h
    }

    async fn grant(&self, checks: Value) {
        let key = self.f.user.to_string_lossy().into_owned();
        let done =
            self.f.state.db.call(move |conn| store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: checks}})));
        done.await.unwrap();
    }

    fn paused(&self) -> Vec<u8> {
        std::fs::read(self.journals.join(&self.id).join("journal.json")).unwrap()
    }

    /// A write-back of nobody's that has made a file: it is to be taken back.
    fn beside(&self, id: &str) {
        let dir = self.journals.join(id);
        std::fs::create_dir_all(dir.join("new")).unwrap();
        std::fs::write(dir.join("new/0"), "同伴\n").unwrap();
        let mut other = journal::read(&self.journals.join(&self.id)).unwrap();
        let mut op = other.ops.iter().find(|op| op.kind == OpKind::Add).unwrap().clone();
        (op.path, op.status, op.phase) = (BESIDE.into(), OpStatus::Done, Step::A2);
        (op.new_hash, op.pre, op.post) = (journal::blob_id_file(&dir.join("new/0")).unwrap(), None, Some("new/0".into()));
        other.id = id.into();
        other.planned_dirs.clear();
        other.created_dirs.clear();
        other.ops = vec![op];
        journal::write(&dir, &other).unwrap();
        std::fs::write(self.f.user.join(BESIDE), "同伴\n").unwrap();
    }

    /// One that nobody can read.
    fn unreadable(&self, id: &str) {
        let dir = self.journals.join(id);
        std::fs::create_dir_all(dir.join("pre")).unwrap();
        std::fs::write(dir.join("pre/0"), "x").unwrap();
        std::fs::write(dir.join("journal.json"), "{\"version\":1,\"id\":").unwrap();
    }

    async fn restart(&self) {
        settle::recover_all(&self.f.state.data_dir, &self.f.state.db).await.unwrap();
        self.f.state.db.call(runs::recover).await.unwrap();
        recovery_ops::reconcile(&self.f.state).await;
    }

    async fn message(&self) -> String {
        self.f.run(PLAN_A).await.unwrap()["writeBack"]["message"].as_str().unwrap_or_default().to_string()
    }

    /// Without the file of [`Half::beside`].
    fn files(&self) -> Bytes {
        contents(&self.f.user).into_iter().filter(|(path, _)| path != BESIDE).collect()
    }
}

/// The paused one between one to be taken back and one that nobody can read, in all six orders, at every caller.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_journal_is_left_alone_among_three_in_every_order() {
    let (a, b, y, z) =
        ("wb-000000000000000000000000", "wb-000000000000000000000001", "wb-zzzzzzzzzzzzzzzzzzzzzzzy", "wb-zzzzzzzzzzzzzzzzzzzzzzzz");
    // Who is first, second and third.
    for (order, back, unread) in [("PRU", y, z), ("PUR", z, y), ("RPU", a, z), ("UPR", z, a), ("RUP", a, b), ("URP", b, a)] {
        let h = Half::new(&format!("accr6b2r-three-{order}")).await;
        h.beside(back);
        h.unreadable(unread);
        let paused = h.paused();
        let same = |when: &str| {
            assert_eq!(h.files(), h.half, "{order} {when}: the user's files");
            assert_eq!(h.paused(), paused, "{order} {when}: the paused journal");
        };
        h.restart().await;
        same("start");
        assert!(!h.f.user.join(BESIDE).exists(), "{order}: the other was not taken back");
        assert!(h.journals.join(unread).join("journal.json").is_file(), "{order}: the unreadable one is gone");
        let told = h.message().await;
        assert!(told.contains("停在了半路") && told.contains("程序没有继续写回"), "{order}: {told}");

        let project = work::find(&h.f.state, &h.f.user.to_string_lossy()).await.unwrap().unwrap();
        // Before a sync.
        let never = std::sync::atomic::AtomicBool::new(false);
        let sync = jobs::operate(&h.f.state, &project, &never, None, &Native, &mut |_, _, _| {}).await.unwrap_err().to_string();
        same("sync");
        // Before the write-back of another run.
        let mut other = h.f.run(PLAN_A).await.unwrap();
        (other["runId"], other["writeBack"]) = (json!("run_other"), Value::Null);
        let (path, branch, sha) =
            (other["candidatePath"].as_str().unwrap(), other["candidateBranch"].as_str().unwrap(), other["candidateSha"].as_str().unwrap());
        let base = crate::orchestrator::git_run::Base {
            workspace: other["workspace"].as_str().unwrap().into(),
            repository: other["repository"].as_str().unwrap().into(),
            original_branch: other["originalBranch"].as_str().unwrap().into(),
            original_sha: other["originalSha"].as_str().unwrap().into(),
        };
        let candidate = RunIntegration::reconnect(&base, Path::new(path), branch, sha).await.unwrap();
        let landing = crate::local::publish::land(&h.f.state, &candidate, &other, None, async { None }, || false).await;
        let crate::local::publish::Landing::Waiting(record) = landing else { panic!("{order}: {landing:?}") };
        same("another write-back");
        // The question before a deletion.
        let asked = routes::tests::told_first(&h.f.state, &project.id).await;
        same("deletion asked");
        eprintln!("Q5 {order}\n  sync: {sync}\n  land: {}\n  about: {}", record["message"], asked["about"]);
        // The user gives the run up: byte for byte as before.
        let ended = h.f.click("end").await;
        assert!(ended.is_ok(), "{order}: {}", ended.unwrap_err().message);
        assert_eq!(h.files(), h.before, "{order}: not put back");
        h.f.finished().await;
    }
}

/// The record of the paused one was cut off in the middle by a power cut.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_journal_that_was_cut_off_is_not_touched() {
    let h = Half::new("accr6b2r-cut").await;
    let whole = h.paused();
    std::fs::write(h.journals.join(&h.id).join("journal.json"), &whole[..whole.len() / 2]).unwrap();
    h.restart().await;
    eprintln!("Q5 cut, revoked: {}", h.message().await);
    assert_eq!((h.files(), h.paused()), (h.half.clone(), whole[..whole.len() / 2].to_vec()));
    h.grant(json!(["test"])).await;
    let told = h.f.click("publish").await.map_err(|e| e.message);
    eprintln!("Q5 cut, granted again, publish: {told:?}\n  {}", h.message().await);
    assert!(told.is_err());
    assert_eq!(h.files(), h.half, "written by a journal nobody can read");
    h.restart().await;
    assert_eq!(h.files(), h.half);
    let ended = h.f.click("end").await.map_err(|e| e.message);
    eprintln!("Q5 cut, end: {ended:?}\n  {}", h.f.run(PLAN_A).await.unwrap()["summary"]);
    assert_eq!(h.files(), h.half, "nobody knows what was there");
    h.f.finished().await;
}

/// A copy of the record under another run's id, whose plan it is not: it does not carry the paused one on.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_the_record_does_not_carry_the_paused_one_on() {
    for other in ["run_aaa", "run_zzz"] {
        let h = Half::new("accr6b2r-twice").await;
        let mut run = h.f.run(PLAN_A).await.unwrap();
        run["runId"] = json!(other);
        run["policy"] = json!({});
        h.f.state.db.call(move |conn| runs::save_run(conn, other, &run)).await.unwrap();
        let paused = h.paused();
        h.restart().await;
        eprintln!("Q5 twice, {other}: {}", h.message().await);
        assert_eq!((h.files(), h.paused()), (h.half.clone(), paused), "{other}");
        h.f.finished().await;
    }
}

/// The record lost the id of its journal, or names another: what becomes of the half that is in the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_that_no_record_names_is_put_back_whole() {
    for id in [Value::Null, json!("wb-00000000000000000000beef")] {
        let h = Half::new("accr6b2r-lost-id").await;
        let (lost, record) = (id.clone(), h.f.run(PLAN_A).await.unwrap());
        let mut run = record;
        run["writeBack"]["id"] = id;
        h.f.state.db.call(move |conn| runs::save_run(conn, PLAN_A, &run)).await.unwrap();
        h.restart().await;
        let now = h.files();
        eprintln!("Q5 id={lost}: half={} before={} open={} {}", now == h.half, now == h.before, h.f.open_journals(), h.message().await);
        // Never a third thing.
        assert!(now == h.half || now == h.before, "{lost}");
        h.f.finished().await;
    }
}

/// Everything under the data folder but the database: names, and the bytes of files.
fn data(h: &Half) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let (mut all, mut left) = (Vec::new(), vec![h.f.mirror.parent().unwrap().parent().unwrap().to_path_buf()]);
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                all.push((path.clone(), None));
                left.push(path);
            } else {
                // A lock file is opened by everybody who looks, and may be locked now.
                all.push((path.clone(), std::fs::read(&path).ok()));
            }
        }
    }
    all.sort();
    all
}

/// The first click on "delete" reads only; the second puts back what was paused, and keeps what the user wrote since.
#[tokio::test(flavor = "multi_thread")]
async fn asking_for_a_deletion_makes_nothing_and_a_deletion_keeps_the_users_version() {
    for (k, path) in [(0, "别的.txt"), (1, "新/里/页.txt"), (2, "说明.txt")] {
        let h = Half::cut_at(&format!("accr6b2r-delete-{k}"), k).await;
        h.restart().await;
        let project = work::find(&h.f.state, &h.f.user.to_string_lossy()).await.unwrap().unwrap();
        // Once before, so that what any look makes once is there.
        drop(routes::tests::told_first(&h.f.state, &project.id).await);
        let (before, run) = (data(&h), h.f.run(PLAN_A).await.unwrap());
        let asked = routes::tests::told_first(&h.f.state, &project.id).await;
        let after = data(&h);
        let only = |a: &[(PathBuf, Option<Vec<u8>>)], b: &[(PathBuf, Option<Vec<u8>>)]| {
            a.iter().filter(|one| !b.contains(one)).map(|(path, _)| path.clone()).collect::<Vec<_>>()
        };
        assert_eq!((only(&after, &before), only(&before, &after)), (vec![], vec![]));
        assert!(!after.iter().any(|(path, _)| path.to_string_lossy().contains(".deleting")));
        assert_eq!((h.files(), h.f.run(PLAN_A).await.unwrap()), (h.half.clone(), run));
        if k == 0 {
            eprintln!("Q6 asked: {}", asked["about"]);
        }

        // The user goes on with a file that the write-back had already done.
        std::fs::write(h.f.user.join(path), "我后来改的\n").unwrap();
        let mine = || std::fs::read(h.f.user.join(path)).is_ok_and(|bytes| bytes == "我后来改的\n".as_bytes());
        let first = routes::tests::delete_project(&h.f.state, &project.id).await;
        eprintln!("Q6 {path} first yes: {first:?} / there={}", mine());
        let named = first.as_ref().is_err_and(|told| told.contains(path));
        assert!(mine() || named, "{path}: the user's version is gone, and nobody said so: {first:?}");
        if first.is_err() {
            let second = routes::tests::delete_project(&h.f.state, &project.id).await;
            eprintln!("Q6 {path} second yes: {second:?} / there={}", mine());
        }
        for (name, bytes) in h.before.iter().filter(|(name, _)| name != path) {
            assert_eq!(std::fs::read(h.f.user.join(name)).ok().as_ref(), Some(bytes), "{path}: {name}");
        }
        h.f.finished().await;
    }
}

/// A deletion while one is paused and another cannot be read: what it came to.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_beside_an_unreadable_journal_puts_the_paused_one_back() {
    let h = Half::new("accr6b2r-delete-two").await;
    h.unreadable("wb-000000000000000000000000");
    h.restart().await;
    let project = work::find(&h.f.state, &h.f.user.to_string_lossy()).await.unwrap().unwrap();
    let told = routes::tests::delete_project(&h.f.state, &project.id).await;
    eprintln!("Q6 beside an unreadable one: {told:?} / half={} before={}", h.files() == h.half, h.files() == h.before);
    if told.is_ok() {
        assert_eq!(h.files(), h.before, "deleted with half a write-back in the folder");
    } else {
        assert!(h.files() == h.before || h.files() == h.half);
    }
    h.f.finished().await;
}

/// The digest of what a card shows is asked for by the click: one that was shown something else is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_on_what_was_not_shown_is_refused() {
    let g = gate(true).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    over.restore(Why::Checks).await;
    let before = over.project().await;
    let run = over.record().await;
    let request =
        json!({"action": "publish", "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": "k", "shown": "0"});
    let refused = recovery_ops::confirm(&over.state, &over.session, RUN, &request).await.expect_err("landed");
    assert!(shown::is_refusal(&refused), "{}", refused.message);
    assert_eq!(over.project().await, before);
    over.close().await;
}

// ---- what came of the above (r6b2r2) ----

const PUTS_BACK: &str = "恢复成写回之前的内容";

impl Half {
    /// A power cut in the middle of its journal.
    fn cut_journal(&self) {
        let whole = self.paused();
        std::fs::write(self.journals.join(&self.id).join("journal.json"), &whole[..whole.len() / 2]).unwrap();
    }

    async fn about(&self) -> String {
        let project = work::find(&self.f.state, &self.f.user.to_string_lossy()).await.unwrap().unwrap();
        routes::tests::told_first(&self.f.state, &project.id).await["about"].to_string()
    }
}

/// The words for a paused one whose journal nobody can read promise nothing that the two buttons cannot do: in the
/// record, on the card, at a sync, and where a click was refused under the lock. One that can be read keeps its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_journal_that_cannot_be_read_is_not_promised_to_be_put_back() {
    let h = Half::new("accr6b2r-cut-words").await;
    h.restart().await;
    let (whole, readable) = (h.paused(), h.message().await);
    assert!(readable.contains(PUTS_BACK) && readable.contains("重新授权"), "{readable}");

    h.cut_journal();
    h.restart().await;
    let record = h.f.run(PLAN_A).await.unwrap();
    let card = h.f.preview().await;
    let project = work::find(&h.f.state, &h.f.user.to_string_lossy()).await.unwrap().unwrap();
    let never = std::sync::atomic::AtomicBool::new(false);
    let sync = jobs::operate(&h.f.state, &project, &never, None, &Native, &mut |_, _, _| {}).await.unwrap_err().to_string();
    let refused = crate::local::publish::not_allowed(&record, "授权撤了。");
    let text = |said: &Value| said["message"].as_str().unwrap().to_string();
    for (place, told) in
        [("record", text(&record["writeBack"])), ("card", text(&card["writeBack"])), ("sync", sync), ("click", text(&refused))]
    {
        assert!(!told.contains(PUTS_BACK) && !told.contains("授权"), "{place}: {told}");
        assert!(told.contains("记录读不出来") && told.contains(BTN_END) && told.contains("文件保持现在的样子"), "{place}: {told}");
    }
    // The question before the end promises it too, but for one that is not confirmed.
    assert_eq!((&card["writeBack"]["unconfirmed"], &card["actions"]), (&json!(true), &json!(["end"])), "{card}");

    // It can be read again: so are its words.
    std::fs::write(h.journals.join(&h.id).join("journal.json"), whole).unwrap();
    h.restart().await;
    let card = h.f.preview().await;
    assert_eq!((h.message().await, &card["writeBack"]["unconfirmed"]), (readable, &Value::Null), "{card}");

    // What was said comes true.
    h.cut_journal();
    h.restart().await;
    h.f.click("end").await.unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(h.files(), h.half);
    h.f.finished().await;
}

/// What is said before a deletion of a write-back that nobody can read, whoever has the grants: it is not put back, and
/// the only copy of what was there goes with the project.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_does_not_promise_to_put_back_what_nobody_can_read() {
    let h = Half::new("accr6b2r-delete-cut").await;
    h.grant(json!(["test"])).await;
    let (promise, lost) = ("写到一半的写回恢复成写回之前的内容", "删除后写回之前的内容可能找不回来");
    let about = h.about().await;
    assert!(about.contains(promise) && !about.contains("读不出来"), "{about}");
    // One beside it that can be read does not speak for the other.
    h.unreadable("wb-000000000000000000000000");
    let about = h.about().await;
    assert!(!about.contains(promise) && about.contains(lost), "{about}");
    std::fs::remove_dir_all(h.journals.join("wb-000000000000000000000000")).unwrap();

    h.cut_journal();
    h.restart().await;
    let about = h.about().await;
    assert!(!about.contains(promise), "{about}");
    assert!(about.contains("记录读不出来") && about.contains(lost) && about.contains("先拷出来"), "{about}");
    let project = work::find(&h.f.state, &h.f.user.to_string_lossy()).await.unwrap().unwrap();
    routes::tests::delete_project(&h.f.state, &project.id).await.unwrap();
    assert_eq!(h.files(), h.half, "as it was said: not put back");
    h.f.finished().await;
}

/// Two runs name the same journal: one may go on, the other is paused. Then nothing goes on with it, in either order.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_journal_stays_paused_though_another_run_wants_it() {
    use crate::orchestrator::still_allowed::{JournalPolicy, check_journal_policy};
    for plan in ["aaa", "zzz"] {
        let h = Half::new("accr6b2r-wanted-too").await;
        let other = format!("run_{plan}");
        let id = other.clone();
        let asked = h.f.state.db.call(move |conn| {
            let first = runs::get_run(conn, PLAN_A)?.unwrap();
            let sid = first["sessionId"].as_str().unwrap();
            let card = repo::list_messages(conn, sid)?.into_iter().find(|m| m["planPayload"]["planId"] == first["planId"]).unwrap();
            let (mut plan_of, mut run) = (card["planPayload"].clone(), first.clone());
            for of in [&mut plan_of, &mut run] {
                (of["planId"], of["runId"]) = (json!(plan), json!(id));
            }
            // As one that was approved after the grant had gone.
            run["policy"] = store::read_policy_whole(conn)?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m_other', ?1, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?2, 99)",
                rusqlite::params![sid, plan_of.to_string()],
            )?;
            runs::save_run(conn, &id, &run)?;
            Ok((check_journal_policy(conn, &first), check_journal_policy(conn, &run)))
        });
        let (paused, wanted) = asked.await.unwrap();
        assert!(matches!(paused, JournalPolicy::Pause { unreadable: false, .. }), "{paused:?}");
        assert_eq!(wanted, JournalPolicy::Forward);
        let journal = h.paused();
        h.restart().await;
        assert_eq!((h.files(), h.paused()), (h.half.clone(), journal), "{other}: went on with it");
        h.f.finished().await;
    }
}

/// A passed result on Git that waits as `REVIEWED` is in the list for a click that was refused, and for that commit.
/// One that nobody clicked on is told of in the summary of its run, as before this line.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_click_on_this_very_result_puts_a_reviewed_one_into_the_list() {
    let g = gate(false).await;
    g.stopped_by(Why::Checks, At::Lock).await;
    let over = g.ends().await;
    let mut run = over.record().await;
    run["phase"] = json!("REVIEWED");
    assert!(run["resumed"] != true && run["targetKind"] != "localFolder", "{run}");
    for (intent, listed) in [(run["candidateSha"].clone(), true), (Value::Null, false), (json!(over.base), false)] {
        run["publishIntent"] = intent;
        assert_eq!(recovery::visible(&over.state, &run), listed, "{}", run["publishIntent"]);
    }
    over.close().await;
}
