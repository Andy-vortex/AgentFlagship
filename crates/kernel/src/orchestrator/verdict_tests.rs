//! What becomes of a run is decided in one place, by one at a time (`take_back::alone`): whoever comes in between finds
//! it decided. The one who decides is stopped where the other could slip in, not caught there by chance.

use super::super::super::wrap_up::{At, Pause};
use super::super::super::{late, take_back};
use super::*;

/// Who decides about a run whose card was approved, or is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Who {
    /// A click on the card.
    Approve,
    /// "Go on" in the recovery list.
    GoOn,
    /// An old click on the card of a run that an earlier version left approved and not begun.
    GiveBack,
    /// What a start does with a run that was at work, when it is done later.
    Interrupt,
    /// The run itself, when none of its members could be started.
    Ends,
}

impl Who {
    fn at(self) -> At {
        match self {
            Who::Approve => At::Approved,
            Who::GoOn => At::GoingOn,
            Who::GiveBack => At::PuttingBack,
            Who::Interrupt => At::Interrupting,
            Who::Ends => At::Ending,
        }
    }

    /// Makes what this one finds.
    async fn before(self, w: &mut World, round: usize) {
        w.card(round).await;
        w.script(round, 0, "PASS");
        match self {
            Who::Approve => {}
            Who::Ends => w.sql(ROW_GONE.replace("{RUNNING}", RUNNING)).await,
            Who::Interrupt => cut_off(w, round).await,
            Who::GoOn | Who::GiveBack => {
                cut_off(w, round).await;
                w.sql(format!(
                    "UPDATE app_settings SET value_json = json_remove(value_json, '$.cardBefore') WHERE key = 'orchestration_run:run_p{round}';"
                ))
                .await;
                late::interrupt(&w.state, format!("run_p{round}")).await;
                assert_eq!(w.run(round).await["phase"], "INTERRUPTED");
            }
        }
    }

    async fn asks(self, w: &mut World, round: usize) -> Asked {
        let (sid, plan, mid) = (w.f.session_id.clone(), format!("p{round}"), format!("m{round}"));
        let mut request = json!({"planId": plan, "messageId": mid, "revisionCount": 0});
        match self {
            Who::Approve | Who::Ends | Who::GiveBack => {
                if super::plan(w, round).await["status"] == "PENDING" {
                    let card = shown::plan_card(&w.state, &sid, &plan, Some(&mid), &request).await.unwrap();
                    for (task, list) in card["routes"].as_object().unwrap() {
                        w.agreed.insert(task.clone(), list.as_array().unwrap().clone());
                    }
                    request["shown"] = card["digest"].clone();
                }
            }
            Who::GoOn => {
                // Without an entry in the list there is nothing to click on: then it is a click on what is not there.
                let preview = if listed(w, round).await.is_some() { w.preview(&w.run(round).await).await } else { Value::Null };
                let revision = preview["revision"].as_i64().unwrap_or(0);
                let sha = preview["expectedSha"].as_str().unwrap_or_default();
                request = json!({"action": "resume", "revision": revision, "expectedSha": sha, "idempotencyKey": format!("k{round}"),
                    "shown": preview["shown"].as_str().unwrap_or_default()});
            }
            Who::Interrupt => {}
        }
        Asked { who: self, state: w.state.clone(), session: sid, run: format!("run_p{round}"), request }
    }
}

struct Asked {
    who: Who,
    state: Shared,
    session: String,
    run: String,
    request: Value,
}

type Told = tokio::task::JoinHandle<Result<(), String>>;

impl Asked {
    fn go(self) -> Told {
        tokio::spawn(async move {
            match self.who {
                Who::Approve | Who::Ends | Who::GiveBack => {
                    approve::approve(&self.state, &self.session, &self.request).await.map_err(|e| e.message)
                }
                Who::GoOn => {
                    recovery_ops::confirm(&self.state, &self.session, &self.run, &self.request).await.map(|_| ()).map_err(|e| e.message)
                }
                Who::Interrupt => {
                    late::interrupt(&self.state, self.run).await;
                    Ok(())
                }
            }
        })
    }
}

const ROW_GONE: &str = "CREATE TRIGGER gone_i AFTER INSERT ON app_settings WHEN {RUNNING} BEGIN DELETE FROM thread_nodes; END;
     CREATE TRIGGER gone_u AFTER UPDATE ON app_settings WHEN {RUNNING} BEGIN DELETE FROM thread_nodes; END;";

/// The run of this round as a kernel leaves it that is gone before any member was started: nobody works for it.
async fn cut_off(w: &mut World, round: usize) {
    let busy: Vec<_> = MEMBERS.iter().filter_map(|m| w.registry().try_acquire("/elsewhere", m, 9, None)).collect();
    click(w, round).await.unwrap();
    w.settled().await;
    w.registry().remove(&format!("run_p{round}"));
    drop(busy);
    assert_eq!(w.run(round).await["phase"], "RUNNING");
}

/// Lets `first` go as far as the place where it has decided and nothing is done yet.
async fn stopped(w: &World, first: Asked) -> (Arc<Pause>, Told) {
    let pause = Arc::new(Pause { at: first.who.at(), reached: Default::default(), go: Default::default() });
    let registry = w.registry();
    *registry.verdicts.pause.lock().unwrap() = Some(pause.clone());
    let who = first.who;
    let first = first.go();
    tokio::time::timeout(LIMIT, pause.reached.notified()).await.unwrap_or_else(|_| panic!("{who:?} does not come to its place"));
    *registry.verdicts.pause.lock().unwrap() = None;
    (pause, first)
}

/// Lets `second` come in between: it waits for its turn, or it is through.
async fn between(w: &World, second: Asked) -> Told {
    waiting(w, second, 1).await
}

/// The same behind `others`, who have the turn or wait for it.
async fn waiting(w: &World, second: Asked, others: usize) -> Told {
    let run = second.run.clone();
    let second = second.go();
    let began = Instant::now();
    while !second.is_finished() && w.registry().verdicts.asked(&run) <= others {
        assert!(began.elapsed() < LIMIT, "neither waits nor ends");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    second
}

async fn told(who: Told) -> Result<(), String> {
    tokio::time::timeout(LIMIT, who).await.expect("an answer").unwrap()
}

fn starts(w: &World, task: &str) -> usize {
    let of = format!("[执行单] {task} ");
    w.f.stub_calls().iter().filter(|c| c["event"] == "argv" && c.to_string().contains(&of)).count()
}

// Every one of them against every other: each run has one end, the card says which, and no task is started twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_begun_gone_on_with_or_given_back_and_only_one_of_these() {
    let mut worlds = tokio::task::JoinSet::new();
    for first in [Who::Approve, Who::GoOn, Who::GiveBack, Who::Interrupt, Who::Ends] {
        worlds.spawn(async move {
            let mut w = world().await;
            for (i, second) in [Who::Approve, Who::GoOn, Who::GiveBack, Who::Interrupt].into_iter().enumerate() {
                let round = i + 1;
                let scene = format!("{first:?}, then {second:?}");
                first.before(&mut w, round).await;
                let (one, other) = (first.asks(&mut w, round).await, second.asks(&mut w, round).await);
                let (pause, one) = stopped(&w, one).await;
                assert_eq!(w.judge(), 0, "{scene}");
                let other = between(&w, other).await;
                pause.go.notify_one();
                let (one, other) = (told(one).await, told(other).await);
                let scene = format!("{scene}: {one:?} / {other:?}");
                if first == Who::Ends {
                    w.sql("DROP TRIGGER gone_i; DROP TRIGGER gone_u;".into()).await;
                }
                if matches!(first, Who::Approve | Who::GoOn) {
                    // It is begun; whoever clicked on the card meanwhile is told so.
                    assert!(one.is_ok() && (other.is_ok() || second == Who::GoOn), "{scene}");
                    w.started().await;
                    assert_eq!(super::plan(&w, round).await["status"], "APPROVED", "{scene}");
                    assert!(w.registry().run(&format!("run_p{round}")).is_some(), "{scene}");
                    w.over().await;
                    w.judge();
                    assert_eq!(super::plan(&w, round).await["status"], "APPROVED", "{scene}");
                } else {
                    waits_again(&mut w, round, &scene).await;
                    if first == Who::Ends {
                        let why = super::plan(&w, round).await["notBegun"]["why"].to_string();
                        assert!(why.contains("没能读出要做的任务"), "{scene}: the reason is that of the run: {why}");
                    }
                    starts_once(&mut w, round, &scene).await;
                }
                assert_eq!(starts(&w, &format!("a{round}")), 1, "{scene}");
                assert!(starts(&w, &format!("b{round}")) <= 1, "{scene}");
            }
            w.f.shutdown_current().await;
        });
    }
    let mut wrong = vec![];
    while let Some(done) = worlds.join_next().await {
        wrong.extend(done.err().map(|e| e.to_string()));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// Between the two turns of one click on the card, the first to approve it and the second to see what became of its
// run, somebody else can have one: a run that was gone on with then is not given back.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_gone_on_with_between_the_two_turns_of_a_click_is_not_given_back() {
    let mut w = world().await;
    Who::GoOn.before(&mut w, 1).await;
    let nothing_to_do = Who::Interrupt.asks(&mut w, 1).await;
    let (click, go_on) = (Who::GiveBack.asks(&mut w, 1).await, Who::GoOn.asks(&mut w, 1).await);
    let (free, holds) = stopped(&w, nothing_to_do).await;
    // They get their turns in this order; the click asks for its second one when the other has the first already.
    let click = waiting(&w, click, 1).await;
    let at = Arc::new(Pause { at: At::GoingOn, reached: Default::default(), go: Default::default() });
    *w.registry().verdicts.pause.lock().unwrap() = Some(at.clone());
    let go_on = waiting(&w, go_on, 2).await;
    free.go.notify_one();
    told(holds).await.unwrap();
    tokio::time::timeout(LIMIT, at.reached.notified()).await.expect("it goes on");
    let began = Instant::now();
    while !click.is_finished() && w.registry().verdicts.asked("run_p1") < 2 {
        assert!(began.elapsed() < LIMIT, "the click neither waits nor ends");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    at.go.notify_one();
    let (go_on, click) = (told(go_on).await, told(click).await);
    assert_eq!((go_on, click), (Ok(()), Ok(())));
    assert_eq!(super::plan(&w, 1).await["status"], "APPROVED");
    w.started().await;
    w.over().await;
    assert_eq!(starts(&w, "a1"), 1);
    w.f.shutdown_current().await;
}

/// The kernel is killed now: the next one has what is stored at this moment.
async fn killed(w: &mut World) {
    let file = w.f.data_dir.join("history.db");
    let kept = w.f.data_dir.join("kept.db");
    let _ = std::fs::remove_file(&kept);
    let copy = kept.to_string_lossy().into_owned();
    w.state.db.call(move |conn| Ok(conn.execute("VACUUM INTO ?1", [copy])?)).await.unwrap();
    w.f.shutdown_current().await;
    for beside in ["history.db-wal", "history.db-shm"] {
        let _ = std::fs::remove_file(w.f.data_dir.join(beside));
    }
    std::fs::rename(&kept, &file).unwrap();
    w.restart().await;
}

// The scene that was found: an earlier version left a card approved and nobody started, its user clicks on "go on", and
// an old click on the card comes in between. Killed there, or once the work goes on, the kernel does nothing again
// that it had begun.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_killed_between_a_click_and_its_run_does_no_work_twice() {
    for there in [true, false] {
        let mut w = world().await;
        Who::GoOn.before(&mut w, 1).await;
        let (one, other) = (Who::GoOn.asks(&mut w, 1).await, Who::GiveBack.asks(&mut w, 1).await);
        let (pause, one) = stopped(&w, one).await;
        let other = between(&w, other).await;
        if there {
            // Both end at once with a kernel. The one that waits for its turn first, or it gets the turn of the other.
            other.abort();
            one.abort();
            killed(&mut w).await;
            assert_eq!((super::plan(&w, 1).await["status"].clone(), w.judge()), (json!("APPROVED"), 0));
            // Going on was not begun: it is offered again.
            w.go_on().await;
        } else {
            pause.go.notify_one();
            told(one).await.unwrap();
            let heard = told(other).await;
            w.started().await;
            if super::plan(&w, 1).await["status"] == "PENDING" {
                println!("given back while it works ({heard:?}), and approved again: {:?}", click(&mut w, 1).await);
            }
            killed(&mut w).await;
            let card = super::plan(&w, 1).await;
            if card["status"] == "PENDING" {
                println!("waits again after the start: {:?}", click(&mut w, 1).await);
                w.started().await;
            }
            assert_eq!(card["status"], "APPROVED", "a1 was started {} times: {card}", starts(&w, "a1"));
        }
        w.over().await;
        assert_eq!(starts(&w, "a1"), 1, "killed there: {there}");
        w.f.shutdown_current().await;
    }
}

// A run the start had to leave alone, found by a click before anything else looks at it: none of its tasks goes on
// being shown as one that waits.
#[tokio::test(flavor = "multi_thread")]
async fn no_task_of_a_run_that_is_given_back_still_waits() {
    let mut w = world().await;
    w.card(1).await;
    w.script(1, 0, "PASS");
    cut_off(&mut w, 1).await;
    assert_eq!(w.thread(1, "a1").await["status"], "PENDING");
    let heard = told(Who::GiveBack.asks(&mut w, 1).await.go()).await.unwrap_err();
    assert!(heard.contains("方案回到了待批准"), "{heard}");
    for task in ["a1", "b1"] {
        let thread = w.thread(1, task).await;
        assert_eq!((&thread["status"], &thread["latestLine"]), (&json!("FAILED"), &json!("没有开始，方案回到了待批准")), "{task}");
    }
    assert!(!take_back::never_began(&w.run(1).await) || w.run(1).await["notBegun"] == true);
    waits_again(&mut w, 1, "left alone").await;
    starts_once(&mut w, 1, "left alone").await;
    w.f.shutdown_current().await;
}

// What was paid for is never taken for nothing: a member that was started and failed has used the yes up.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_that_was_started_and_failed_uses_the_yes_up() {
    let mut w = world().await;
    w.card(1).await;
    w.script(1, 3, "PASS");
    click(&mut w, 1).await.unwrap();
    let began = Instant::now();
    while !w.run(1).await["phase"].as_str().is_some_and(|phase| ["BLOCKED", "INTERRUPTED"].contains(&phase)) {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let paid = w.judge();
    assert!(paid >= 1);
    for again in ["at once", "after a start of the program"] {
        let (card, run) = (super::plan(&w, 1).await, w.run(1).await);
        assert_eq!(
            (&card["status"], &card["notBegun"], &run["notBegun"]),
            (&json!("APPROVED"), &Value::Null, &Value::Null),
            "{again}: {run}"
        );
        told(Who::GiveBack.asks(&mut w, 1).await.go()).await.unwrap();
        super::super::super::dispatch::schedule(&w.state);
        w.settled().await;
        assert_eq!((super::plan(&w, 1).await["status"].clone(), starts(&w, "a1")), (json!("APPROVED"), paid), "{again}");
        w.restart().await;
    }
    w.f.shutdown_current().await;
}

/// A click on "go on" for the run of a card that waits again, by somebody who has all that the record says: the list
/// does not have it.
async fn behind_the_list(w: &World, round: usize) -> Asked {
    let run = w.run(round).await;
    let preview = w.preview(&run).await;
    let request = json!({"action": "resume", "revision": run["revision"], "expectedSha": preview["expectedSha"].as_str().unwrap_or_default(),
        "idempotencyKey": format!("behind{round}"), "shown": preview["shown"].as_str().unwrap_or_default()});
    Asked { who: Who::GoOn, state: w.state.clone(), session: w.f.session_id.clone(), run: format!("run_p{round}"), request }
}

/// Which of the two clicks comes first.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    Card,
    List,
    Neither,
}

// There is one way to start a card that waits again: its own. Twenty times one after the other, in both orders, and
// twenty times at once, "go on" for the run that never began starts nothing, and the card starts it one time.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_waits_again_is_started_by_its_own_click_only() {
    let mut worlds = tokio::task::JoinSet::new();
    for first in [First::Card, First::List, First::Neither, First::Neither] {
        worlds.spawn(async move {
            let mut w = world().await;
            for round in 1..=10 {
                let scene = format!("{first:?} {round}");
                w.card(round).await;
                w.script(round, 0, "PASS");
                w.sql("CREATE TRIGGER no_row BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'x'); END;".into()).await;
                click(&mut w, round).await.unwrap_err();
                w.sql("DROP TRIGGER no_row;".into()).await;
                assert_eq!(listed(&w, round).await, None, "{scene}: the list offers a second way");
                let go_on = behind_the_list(&w, round).await;
                let card = Who::Approve.asks(&mut w, round).await;
                let (card, go_on) = match first {
                    First::Card => {
                        let card = told(card.go()).await;
                        (card, told(go_on.go()).await)
                    }
                    First::List => {
                        let go_on = told(go_on.go()).await;
                        assert_eq!(
                            (super::plan(&w, round).await["status"].clone(), w.judge()),
                            (json!("PENDING"), 0),
                            "{scene}: {go_on:?}"
                        );
                        (told(card.go()).await, go_on)
                    }
                    First::Neither => {
                        let (card, go_on) = (card.go(), go_on.go());
                        (told(card).await, told(go_on).await)
                    }
                };
                assert!(card.is_ok() && go_on.is_err(), "{scene}: {card:?} / {go_on:?}");
                w.started().await;
                w.over().await;
                w.judge();
                let run = w.run(round).await;
                let tries = run["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == format!("a{round}")).count();
                assert_eq!((starts(&w, &format!("a{round}")), tries), (1, 1), "{scene}: {run}");
                assert!(starts(&w, &format!("b{round}")) <= 1, "{scene}");
            }
            w.f.shutdown_current().await;
        });
    }
    let mut wrong = vec![];
    while let Some(done) = worlds.join_next().await {
        wrong.extend(done.err().map(|e| e.to_string()));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
