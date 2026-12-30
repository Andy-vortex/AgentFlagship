//! Pausing a terminal: what is said to be paused does not run, nor does anything it started.
//!
//! That something stands still is shown against a process of the test's own that does the same work and
//! goes on meanwhile, not against the clock.

use super::*;
use crate::orchestrator::member_fixture_tests::{HANGS, Stuck};
use std::process::{Child, Command, Stdio};

/// Adds a byte to the file every 20 ms.
const COUNT: &str = "const f=process.argv[1];setInterval(()=>require('fs').appendFileSync(f,'.'),20);";

/// Counts in `lead`; what it starts counts in `child`, and in `orphan` in a process whose parent has
/// exited (POSIX: in a session of its own too).
const MEMBER: &str = concat!(
    "const [dir,count,how]=process.argv.slice(1);const {spawn}=require('child_process');const path=require('path');",
    "const o={stdio:'ignore',windowsHide:true};const at=n=>path.join(dir,n);",
    "spawn(process.execPath,['-e',count,at('child')],o);",
    "const between='const [c,f]=process.argv.slice(1);require(\"child_process\").spawn(process.execPath,[\"-e\",c,f],",
    "{stdio:\"ignore\",windowsHide:true,detached:true}).unref()';",
    "spawn(process.execPath,['-e',between,count,at('orphan')],o);",
    "setInterval(()=>require('fs').appendFileSync(at('lead'),'.'),20);",
    "for(const s of ['SIGINT','SIGTERM'])process.on(s,()=>{console.log('left:'+s);if(how!=='stays')process.exit(0)});",
    "process.stdin.on('data',d=>console.log('got:'+String(d).trim()));console.log('ready');",
);
const COUNTERS: [&str; 3] = ["lead", "child", "orphan"];

fn size(dir: &Path, name: &str) -> u64 {
    std::fs::metadata(dir.join(name)).map_or(0, |m| m.len())
}

fn sizes(dir: &Path) -> [u64; 3] {
    COUNTERS.map(|name| size(dir, name))
}

/// The process that goes on.
struct Other(Child, crate::util::TestDir);

impl Other {
    fn start() -> Other {
        let dir = crate::util::test_dir("pty-pause-other");
        let mut command = Command::new("node");
        command.args(["-e", COUNT]).arg(dir.join("other")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, contain::windows::CREATE_NO_WINDOW);
        Other(command.spawn().expect("node"), dir)
    }

    /// Waits until it has counted `n` further.
    async fn counts(&self, n: u64) {
        let from = size(&self.1, "other");
        assert!(until(Duration::from_secs(30), || size(&self.1, "other") >= from + n).await, "the process of the test itself stands still");
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Member {
    dir: crate::util::TestDir,
    manager: PtyManager,
    seen: Seen,
    watched: Watched,
    other: Other,
}

async fn member(id: &str, limit: Option<Duration>) -> Member {
    member_that(id, "goes", limit).await
}

/// `how`: "goes" when it is asked to, "stays", or "ages": it is given an hour to go.
async fn member_that(id: &str, how: &str, limit: Option<Duration>) -> Member {
    let dir = crate::util::test_dir("pty-pause");
    let (manager, seen, _, _) = manager();
    let mut spec = node(id, MEMBER, &[&dir.to_string_lossy(), COUNT, how]);
    spec.time_limit = limit;
    if how == "stays" {
        spec.grace = Duration::from_secs(4);
    }
    if how == "ages" {
        spec.grace = Duration::from_secs(3600);
    }
    let (_, watched) = manager.create_watched(spec).unwrap();
    let counting = until(Duration::from_secs(30), || sizes(&dir).iter().all(|&n| n > 0)).await;
    assert!(counting && wait_for_output(&seen, id, "ready").await, "{:?} {}", sizes(&dir), output(&seen, id));
    Member { dir, manager, seen, watched, other: Other::start() }
}

impl Member {
    /// Nothing of it runs, while the process of the test counts to 50.
    async fn stands_still(&self) {
        self.other.counts(3).await;
        let at = sizes(&self.dir);
        self.other.counts(50).await;
        assert_eq!(sizes(&self.dir), at, "{COUNTERS:?} went on");
    }

    /// How it ended.
    async fn over(&self) -> Arc<PtyExit> {
        tokio::time::timeout(HANGS, self.watched.wait()).await.expect("it is over").0
    }

    async fn runs(&self) {
        let at = sizes(&self.dir);
        let all = until(Duration::from_secs(30), || sizes(&self.dir).iter().zip(at).all(|(&now, then)| now > then + 3)).await;
        assert!(all, "{COUNTERS:?} stand at {at:?}, {:?}", sizes(&self.dir));
    }

    /// Every process of the tree, pinned while it runs.
    #[cfg(windows)]
    fn processes(&self) -> Tracked {
        Tracked::take(&self.watched.0.contained.check().pids)
    }
}

#[tokio::test]
async fn a_paused_member_and_all_it_started_stand_still_until_resumed() {
    let m = member("pause-all", None).await;
    assert_eq!(m.manager.resume("pause-all"), Halted::Already, "it runs");
    assert_eq!(m.manager.pause("pause-all"), Halted::Done);
    assert!(m.manager.is_paused("pause-all"));
    m.stands_still().await;
    // A second pause must not need a second resume.
    assert_eq!(m.manager.pause("pause-all"), Halted::Already);
    // What is typed meanwhile waits for it.
    assert_eq!(m.manager.type_line_if("pause-all", "hello", &|| true), Typed::HandedOver);
    m.stands_still().await;
    assert!(!output(&m.seen, "pause-all").contains("got:hello"));
    assert_eq!(m.manager.resume("pause-all"), Halted::Done);
    assert!(!m.manager.is_paused("pause-all"));
    m.runs().await;
    assert!(wait_for_output(&m.seen, "pause-all", "got:hello").await, "{}", output(&m.seen, "pause-all"));
    // And once more.
    assert_eq!(m.manager.pause("pause-all"), Halted::Done);
    m.stands_still().await;
    assert_eq!(m.manager.resume("pause-all"), Halted::Done);
    m.runs().await;
    m.manager.stop("pause-all").await;
    assert_eq!(m.manager.pause("pause-all"), Halted::NoTerminal);
}

/// Whoever ends a paused member, and however: it does not run again first. This one does not go when it is asked to, so
/// that it would be seen to run for the whole grace.
#[tokio::test]
async fn a_paused_member_is_ended_as_it_stands() {
    let limit = Duration::from_secs(3600);
    for way in ["stop", "stop_all", "limit", "abandon"] {
        let id = format!("pause-{way}");
        let m = member_that(&id, "stays", (way == "limit").then_some(limit)).await;
        #[cfg(windows)]
        let tracked = m.processes();
        assert_eq!(m.manager.pause(&id), Halted::Done);
        let at = sizes(&m.dir);
        #[cfg(windows)]
        {
            m.other.counts(3).await;
            let used = tracked.used();
            m.other.counts(20).await;
            assert_eq!(tracked.used(), used, "{way}: it uses the processor while it is paused");
        }
        match way {
            "stop" => drop(m.manager.stop(&id).await.unwrap()),
            "stop_all" => assert_eq!(m.manager.stop_all(Duration::from_secs(60)).await, 0),
            // It ran out while the member was being paused.
            "limit" => m.watched.0.pauses.send_modify(|p| p.since = p.since.map(|(since, at)| (since + limit, at))),
            _ => assert_eq!(m.manager.abandon_all(Duration::from_secs(60)).await, 0),
        }
        let exit = m.over().await;
        assert_eq!((exit.timed_out, exit.survivors.is_empty()), (way == "limit", true), "{way}: {exit:?}");
        assert!(!m.manager.is_paused(&id), "{way}");
        #[cfg(windows)]
        assert!(survivors_at_exit(&tracked).await.is_empty(), "{way}");
        // Each of them writes every 20 ms as soon as it runs. (Not by the processor time: Windows may count a tick for the
        // end itself.)
        m.stands_still().await;
        assert_eq!(sizes(&m.dir), at, "{way}: {COUNTERS:?} went on");
        assert!(!output(&m.seen, &id).contains("left:SIG"), "{way}: {}", output(&m.seen, &id));
    }
}

/// A tree whose members come and go all the time: four chains in which each process starts the next one, in a session
/// of its own, and exits.
const HOPS: &str = concat!(
    "const [dir,hop]=process.argv.slice(1);const f=require('path').join(dir,'hops');",
    "for(let i=0;i<4;i++)require('child_process').spawn(process.execPath,['-e',hop,f,hop],{stdio:'ignore',windowsHide:true,detached:true}).unref();",
    "setInterval(()=>{},1000);console.log('ready');",
);
/// Writes into a file that is there; without it the chain ends.
const HOP: &str = concat!(
    "const [f,hop]=process.argv.slice(1);const fs=require('fs');if(!fs.existsSync(require('path').dirname(f)))process.exit();",
    "fs.appendFileSync(f,'.');require('child_process').spawn(process.execPath,['-e',hop,f,hop],{stdio:'ignore',windowsHide:true,detached:true}).unref();",
);

#[tokio::test]
async fn a_member_that_starts_processes_all_the_time_is_stopped_whole() {
    let dir = crate::util::test_dir("pty-pause-hops");
    let (manager, seen, _, _) = manager();
    let (_, watched) = manager.create_watched(node("pause-hops", HOPS, &[&dir.to_string_lossy(), HOP])).unwrap();
    let other = Other::start();
    assert!(wait_for_output(&seen, "pause-hops", "ready").await, "{}", output(&seen, "pause-hops"));
    for round in 0..6 {
        let from = size(&dir, "hops");
        assert!(until(Duration::from_secs(60), || size(&dir, "hops") >= from + 5).await, "{round}: the chains go on");
        assert_eq!(manager.pause("pause-hops"), Halted::Done, "{round}");
        let at = size(&dir, "hops");
        other.counts(30).await;
        assert_eq!(size(&dir, "hops"), at, "{round}: somebody went on");
        if round < 5 {
            assert_eq!(manager.resume("pause-hops"), Halted::Done, "{round}");
        }
    }
    let at = size(&dir, "hops");
    let exit = manager.stop("pause-hops").await.unwrap();
    assert!(!exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    tokio::time::timeout(HANGS, watched.wait()).await.expect("it is over");
    other.counts(30).await;
    assert_eq!(size(&dir, "hops"), at, "somebody outlived it");
}

/// The same tree, stopped while it runs: nobody of it is there any more when that is said.
#[tokio::test]
async fn a_member_that_starts_processes_all_the_time_is_ended_whole_while_it_runs() {
    let dir = crate::util::test_dir("pty-stop-hops");
    let (manager, seen, _, _) = manager();
    let (_, _watched) = manager.create_watched(node("stop-hops", HOPS, &[&dir.to_string_lossy(), HOP])).unwrap();
    let other = Other::start();
    assert!(wait_for_output(&seen, "stop-hops", "ready").await, "{}", output(&seen, "stop-hops"));
    assert!(until(Duration::from_secs(60), || size(&dir, "hops") >= 20).await, "the chains go on");
    // Only against a test that hangs: the product gives up by itself before that.
    let exit = tokio::time::timeout(HANGS * 3, manager.stop("stop-hops")).await.expect("it is over").unwrap();
    let at = size(&dir, "hops");
    assert!(!exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    other.counts(30).await;
    assert_eq!(size(&dir, "hops"), at, "somebody outlived it");
}

/// When `has_run` is over, in ms, for a tree that is paused at the first moment of each pair and resumed at the second.
async fn over_after(limit: Duration, pauses: &[(u64, u64)]) -> u128 {
    let state = watch::channel(Pauses::default()).0;
    let started = tokio::time::Instant::now();
    let at = |ms: u64| tokio::time::sleep_until(started + Duration::from_millis(ms));
    let user = async {
        for &(from, to) in pauses {
            at(from).await;
            state.send_modify(|p| p.since = Some((tokio::time::Instant::now(), 0)));
            at(to).await;
            state.send_modify(|p| *p = Pauses { since: None, before: p.before + p.since.unwrap().0.elapsed() });
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = has_run(limit, started, state.subscribe()) => {}
        () = user => {}
    }
    started.elapsed().as_millis()
}

#[tokio::test(start_paused = true)]
async fn the_time_limit_counts_how_long_a_member_ran() {
    let limit = Duration::from_millis(600_000);
    let plain = tokio::time::Instant::now();
    tokio::time::sleep(limit).await;
    let plain = plain.elapsed().as_millis();
    // Never paused: the very moment at which a plain timer ends.
    assert_eq!(over_after(limit, &[]).await, plain);
    // Paused, also for longer than the limit and more than once: later by just that.
    for pauses in [&[(1_000, 31_000)][..], &[(599_000, 5_000_000)], &[(10, 20), (30, 700_000), (700_001, 700_003)]] {
        let paused: u64 = pauses.iter().map(|(from, to)| to - from).sum();
        assert_eq!(over_after(limit, pauses).await, plain + u128::from(paused), "{pauses:?}");
    }
    // Asked for while it is paused, and after pauses: only what is paused from then on counts.
    let state = watch::channel(Pauses::default()).0;
    let first = tokio::time::Instant::now();
    state.send_modify(|p| *p = Pauses { since: Some((first, 0)), before: Duration::from_secs(50) });
    tokio::time::sleep(Duration::from_secs(7_000)).await;
    let asked = tokio::time::Instant::now();
    let over = tokio::spawn(has_run(limit, asked, state.subscribe()));
    tokio::time::sleep(Duration::from_secs(20)).await;
    state.send_modify(|p| *p = Pauses { since: None, before: p.before + first.elapsed() });
    tokio::time::timeout(Duration::from_secs(86_400), over).await.expect("it ends").unwrap();
    assert_eq!(asked.elapsed().as_millis(), plain + 20_000);
    // Paused for good: never. No limit: never.
    let never = tokio::time::timeout(Duration::from_secs(86_400), over_after(limit, &[(5, u64::MAX / 1_000_000)])).await;
    assert!(never.is_err());
    assert!(tokio::time::timeout(Duration::from_secs(86_400), over_after(Duration::MAX, &[(5, 10)])).await.is_err());
}

/// Lets `time` go by for the timers.
async fn passes(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_member_that_is_paused_beyond_its_limit_is_there_and_has_the_rest_of_it_after() {
    let limit = Duration::from_secs(3600);
    let m = member("pause-limit", Some(limit)).await;
    let followed = tokio::spawn({
        let watched = m.watched.0.clone();
        async move { Watched(watched).has_run(limit).await }
    });
    assert_eq!(m.manager.pause("pause-limit"), Halted::Done);
    let since = m.manager.paused_at("pause-limit").expect("paused");
    assert!((crate::util::now_ms() - since).abs() < 600_000, "{since}");
    passes(limit * 3).await;
    m.stands_still().await;
    assert!(m.manager.is_paused("pause-limit") && !followed.is_finished());
    assert_eq!(m.manager.resume("pause-limit"), Halted::Done);
    assert_eq!(m.manager.paused_at("pause-limit"), None);
    m.runs().await;
    assert!(!followed.is_finished());
    passes(limit).await;
    let exit = m.over().await;
    assert!(exit.timed_out && !exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    tokio::time::timeout(HANGS, followed).await.expect("over as well").unwrap();
}

/// Every pause counts, not the last one only.
#[tokio::test]
async fn a_member_that_was_paused_twice_has_the_rest_of_its_limit_after() {
    let limit = Duration::from_secs(3600);
    let m = member("pause-twice", Some(limit)).await;
    for (pause, all) in [(limit * 3, limit * 3), (Duration::from_secs(1), limit * 3 + Duration::from_secs(1))] {
        assert_eq!(m.manager.pause("pause-twice"), Halted::Done);
        passes(pause).await;
        assert_eq!(m.manager.resume("pause-twice"), Halted::Done);
        let before = m.watched.0.pauses.borrow().before;
        assert!(before >= all, "{before:?} of {all:?}");
    }
    m.runs().await;
    assert!(m.watched.0.done.borrow().is_none(), "it had run for less than its limit");
    passes(limit).await;
    let exit = m.over().await;
    assert!(exit.timed_out && exit.survivors.is_empty(), "{exit:?}");
}

/// Somebody else ended its process while it was paused, and its exit is not confirmed yet: the terminal is there, a paused
/// member is not.
#[tokio::test]
async fn a_member_whose_process_was_ended_while_paused_is_not_called_paused() {
    let check: CheckHook = Arc::new(|_| crate::containment::Check { confirmed: false, pids: vec![1] });
    let (manager, seen, _, _) = tuned_manager(ConfirmTiming::DEFAULT, TestHooks { check: Some(check), ..Default::default() });
    let (_, watched) = manager.create_watched(node("pause-left", "console.log('ready');setInterval(()=>{},1000)", &[])).unwrap();
    assert!(wait_for_output(&seen, "pause-left", "ready").await, "{}", output(&seen, "pause-left"));
    let leader = Tracked::take(&[watched.pid().unwrap()]);
    assert_eq!(manager.pause("pause-left"), Halted::Done);
    assert!(manager.is_paused("pause-left") && manager.paused_at("pause-left").is_some());
    leader.end();
    tokio::time::timeout(HANGS, watched.leader_exited()).await.expect("its process is over").expect("told");
    assert!(manager.has("pause-left"), "the terminal is still there");
    assert!(!manager.is_paused("pause-left"));
    assert_eq!(manager.paused_at("pause-left"), None);
    assert_eq!(manager.resume("pause-left"), Halted::Ended);
    manager.abandon_all(Duration::from_secs(10)).await;
}

/// The time limit stops it, and it is given its time to leave: a pause would take that from it.
#[tokio::test]
async fn a_member_that_the_time_limit_stops_is_not_paused() {
    let limit = Duration::from_secs(3600);
    let m = member_that("pause-over", "stays", Some(limit)).await;
    passes(limit).await;
    assert!(wait_for_output(&m.seen, "pause-over", "left:SIG").await, "{}", output(&m.seen, "pause-over"));
    assert_eq!(m.manager.pause("pause-over"), Halted::Ended);
    assert!(!m.manager.is_paused("pause-over"));
    let exit = m.over().await;
    assert!(exit.timed_out && exit.survivors.is_empty(), "{exit:?}");
}

/// Being stopped: a pause now would only keep it from going.
#[tokio::test]
async fn a_member_that_is_being_stopped_is_not_paused() {
    let m = member("pause-late", None).await;
    let stop = lock(&m.watched.0.stop).take();
    assert_eq!(m.manager.pause("pause-late"), Halted::Ended);
    assert!(!m.manager.is_paused("pause-late"));
    m.runs().await;
    stop.unwrap().send(()).unwrap();
    m.over().await;
}

/// Without a Job nobody knows all of its processes: it is not paused, and that is the answer.
#[cfg(windows)]
#[tokio::test]
async fn a_member_that_cannot_be_paused_as_a_whole_goes_on_and_is_not_called_paused() {
    let m = member("pause-degraded", None).await;
    let job = m.watched.0.contained.degrade_for_test().expect("a Job");
    let Halted::Failed(why) = m.manager.pause("pause-degraded") else { panic!("it was called paused") };
    assert!(why.contains("Windows 作业"), "{why}");
    assert!(!m.manager.is_paused("pause-degraded"));
    m.runs().await;
    drop(job);
    m.over().await;
}

/// Started without containment: not everyone could be found, so it is not paused, it gets no signal on Linux, and
/// there is nothing to resume. macOS has no degraded terminal.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_degraded_member_is_not_paused_and_not_touched() {
    const ID: &str = "pause-denied";
    let script = "process.on('SIGCONT',()=>console.log('woken'));\
                  process.stdin.on('data',d=>console.log('got:'+String(d).trim()));console.log('ready')";
    let (manager, seen, _, _) = manager();
    {
        let _denied = containment::denied::deny();
        manager.create_watched(node(ID, script, &[])).unwrap();
    }
    assert!(wait_for_output(&seen, ID, "ready").await);
    let Halted::Failed(why) = manager.pause(ID) else { panic!("it was called paused") };
    let what = if cfg!(windows) { "没有收进 Windows 作业" } else { "降级启动的，没有收容垫片" };
    assert!(why.contains(what) && why.ends_with("没法保证全部停住"), "{why}");
    assert!(!manager.is_paused(ID) && manager.partly_paused(ID).is_none());
    assert_eq!(manager.resume(ID), Halted::Already, "it runs");
    for line in ["one", "two"] {
        assert_eq!(manager.type_line_if(ID, line, &|| true), Typed::HandedOver);
        assert!(wait_for_output(&seen, ID, &format!("got:{line}")).await, "it runs on: {}", output(&seen, ID));
    }
    assert!(!output(&seen, ID).contains("woken"), "it was stopped and let go again");
    manager.stop(ID).await;
}

/// A member that takes nothing of what is typed: whoever stops it does not wait for that write, nor is it given time
/// to go when it cannot be asked to, nor is the write called handed over in the end.
#[tokio::test]
async fn a_member_that_takes_no_input_is_stopped_all_the_same() {
    for way in ["stop", "limit", "stop_all", "abandon"] {
        let id = format!("stuck-{way}");
        let limit = Duration::from_secs(3600);
        let m = member_that(&id, "ages", (way == "limit").then_some(limit)).await;
        let mut stuck = Stuck::put(&m.manager, &id);
        let (manager, name) = (m.manager.clone(), id.clone());
        let typing = tokio::task::spawn_blocking(move || manager.type_line_if(&name, "hello", &|| true));
        stuck.begun().await;
        m.runs().await;
        if way == "limit" {
            passes(limit).await;
        }
        let ending = async {
            match way {
                "stop" => drop(m.manager.stop(&id).await.unwrap()),
                "limit" => {}
                "stop_all" => assert_eq!(m.manager.stop_all(Duration::from_secs(60)).await, 0),
                _ => assert_eq!(m.manager.abandon_all(Duration::from_secs(60)).await, 0),
            }
            m.over().await
        };
        let exit = tokio::time::timeout(HANGS / 2, ending).await.expect("it is stopped while the write goes on");
        assert!(exit.survivors.is_empty(), "{way}: {exit:?}");
        assert!(!typing.is_finished(), "{way}");
        stuck.release.send(()).unwrap();
        assert_eq!(typing.await.unwrap(), Typed::LeftMeanwhile, "{way}");
        m.stands_still().await;
    }
}

/// Asked to leave and not gone yet: what it gets now it may never read.
#[tokio::test]
async fn a_line_that_is_written_when_the_member_is_being_stopped_is_not_called_handed_over() {
    let m = member("stuck-late", None).await;
    let mut stuck = Stuck::put(&m.manager, "stuck-late");
    let manager = m.manager.clone();
    let typing = tokio::task::spawn_blocking(move || manager.type_line_if("stuck-late", "hello", &|| true));
    stuck.begun().await;
    let stop = lock(&m.watched.0.stop).take();
    stuck.release.send(()).unwrap();
    assert_eq!(typing.await.unwrap(), Typed::LeftMeanwhile);
    m.runs().await;
    stop.unwrap().send(()).unwrap();
    m.over().await;
}

/// A part of it stands: whoever ends it does not ask it to go first, since the end of one that runs may let go one that
/// stands. What it runs counts for its limit.
#[tokio::test]
async fn a_member_of_whom_a_part_stands_is_ended_without_letting_it_go_on() {
    let partly = || Halt::Partly(Partly { left: vec![7], why: "part".into() });
    let hook = Arc::new(move |pause: bool| (!pause).then(partly));
    let (manager, seen, _, _) = tuned_manager(ConfirmTiming::DEFAULT, TestHooks { halt: Some(hook), ..Default::default() });
    let dir = crate::util::test_dir("pty-partly");
    let mut spec = node("partly", MEMBER, &[&dir.to_string_lossy(), COUNT, "stays"]);
    spec.grace = Duration::from_secs(3600);
    let (_, watched) = manager.create_watched(spec).unwrap();
    assert!(until(Duration::from_secs(30), || sizes(&dir).iter().all(|&n| n > 0)).await && wait_for_output(&seen, "partly", "ready").await);
    assert_eq!(manager.pause("partly"), Halted::Done);
    let Halted::Partly(told) = manager.resume("partly") else { panic!("all of it goes on") };
    assert_eq!(manager.partly_paused("partly"), Some(told));
    assert!(!manager.is_paused("partly"));
    assert!(watched.0.pauses.borrow().since.is_none(), "its clock goes on");
    let at = sizes(&dir);
    // Within the hour that it would be given to go.
    let exit = tokio::time::timeout(HANGS, manager.stop("partly")).await.expect("at once").unwrap();
    assert!(exit.survivors.is_empty(), "{exit:?}");
    assert_eq!(sizes(&dir), at, "nobody was let go for it");
    assert!(!output(&seen, "partly").contains("left:SIG"), "{}", output(&seen, "partly"));
    assert_eq!(manager.partly_paused("partly"), None);
}

/// The stop comes while the pause is under way, and the pause is done in part only: that is known to whoever ends the
/// member, so it is not asked to go first either.
#[tokio::test]
async fn a_stop_during_a_pause_that_is_done_in_part_does_not_ask_first() {
    let shared: Arc<std::sync::OnceLock<PtyManager>> = Arc::default();
    type Stopping = tokio::task::JoinHandle<Option<Arc<PtyExit>>>;
    let stopping: Arc<Mutex<Option<Stopping>>> = Arc::default();
    let (at, stop, runtime) = (shared.clone(), stopping.clone(), tokio::runtime::Handle::current());
    let hook = Arc::new(move |pause: bool| {
        assert!(pause);
        let manager = at.get().unwrap().clone();
        let terminal = manager.get("meanwhile").unwrap();
        *lock(&stop) = Some(runtime.spawn(async move { manager.stop("meanwhile").await }));
        while lock(&terminal.stop).is_some() {
            std::thread::yield_now();
        }
        Some(Halt::Partly(Partly { left: vec![7], why: "part".into() }))
    });
    let (manager, seen, _, _) = tuned_manager(ConfirmTiming::DEFAULT, TestHooks { halt: Some(hook), ..Default::default() });
    let _ = shared.set(manager.clone());
    let dir = crate::util::test_dir("pty-meanwhile");
    let mut spec = node("meanwhile", MEMBER, &[&dir.to_string_lossy(), COUNT, "stays"]);
    spec.grace = Duration::from_secs(3600);
    manager.create(spec).unwrap();
    assert!(wait_for_output(&seen, "meanwhile", "ready").await, "{}", output(&seen, "meanwhile"));
    let pausing = manager.clone();
    assert_eq!(tokio::task::spawn_blocking(move || pausing.pause("meanwhile")).await.unwrap(), Halted::Ended);
    let stop = lock(&stopping).take().unwrap();
    let exit = tokio::time::timeout(HANGS, stop).await.expect("it was asked to go, and had an hour for it").unwrap().unwrap();
    assert!(exit.survivors.is_empty(), "{exit:?}");
    assert!(!output(&seen, "meanwhile").contains("left:SIG"), "{}", output(&seen, "meanwhile"));
}

/// An orphan of one of the system's own programs, in a session of its own: nobody of its member is above it any more, and
/// macOS withholds its environment with System Integrity Protection on. Then nothing but the record of descent finds it,
/// for the pause, the resume and the end. `sleep` ends on its own at some time.
#[cfg(unix)]
#[tokio::test]
async fn an_orphaned_system_program_stands_and_goes_on_and_ends_with_its_member() {
    // The shell leads the session and stays until it is let go, so that it is seen: one that is over before anybody
    // looks leaves an orphan that nobody knows (`macos/lineage.rs`), which is another case.
    const SCRIPT: &str = "const c=require('child_process').spawn('/bin/sh',\
                          ['-c','/bin/sleep 300 </dev/null >/dev/null 2>&1 & echo $!; read go'],{detached:true,stdio:['pipe','pipe','ignore']});\
                          c.stdout.on('data',d=>console.log('pid:'+String(d).trim()+':ready'));c.on('close',()=>console.log('orphaned'));\
                          process.stdin.on('data',()=>c.stdin.end());setInterval(()=>{},1000)";
    let (manager, seen, _, _) = manager();
    for (name, paused_at_the_end) in [("orphan-paused", true), ("orphan-running", false)] {
        let (_, watched) = manager.create_watched(node(name, SCRIPT, &[])).unwrap();
        assert!(wait_for_output(&seen, name, ":ready").await, "{}", output(&seen, name));
        let told = output(&seen, name);
        let pid: u32 = told.split(':').nth(1).unwrap().parse().unwrap();
        let tracked = Tracked::take(&[pid]);
        let id = tracked.ids[0];
        let row = || contain::posix::process_table().unwrap().entries.into_iter().find(|e| e.identity() == id).expect("it runs");
        let shell = row().ppid;
        let listed = check(&watched.0.contained).await.pids;
        assert!(manager.write(name, "go\n"));
        let orphaned = wait_for_output(&seen, name, "orphaned").await;
        let now = row();
        let stands = || contain::posix::standing_of(&[id]).unwrap() == [pid];
        let paused = (manager.pause(name), stands());
        let resumed = (manager.resume(name), stands());
        let again = paused_at_the_end.then(|| (manager.pause(name), stands()));
        let exit = manager.stop(name).await;
        let survivors = survivors_at_exit(&tracked).await;
        tracked.end();
        assert!(listed.contains(&pid) && orphaned, "{listed:?} {}", output(&seen, name));
        let leader = watched.0.contained.pid();
        assert!(now.ppid != shell && now.pgid != leader && now.sid != Some(leader), "still tied to its member: {now:?}");
        // The parent it has now is none of the member's: launchd, or on Linux whoever adopts for it.
        #[cfg(target_os = "macos")]
        assert_eq!(now.ppid, 1, "{now:?}");
        assert_eq!((paused, resumed), ((Halted::Done, true), (Halted::Done, false)), "{name}");
        assert!(again.is_none_or(|again| again == (Halted::Done, true)), "{name}");
        assert!(survivors.is_empty(), "alive after the end of {name}: {survivors:?}; {exit:?}");
        assert!(exit.is_some_and(|exit| !exit.abandoned), "{name}: confirmed, not given up");
    }
}
