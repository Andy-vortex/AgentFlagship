//! Pausing a terminal: what is said to be paused does not run, nor does anything it started.
//!
//! That something stands still is shown against a process of the test's own that does the same work and
//! goes on meanwhile, not against the clock.

use super::*;
use std::process::{Child, Command, Stdio};

/// Adds a byte to the file every 20 ms.
const COUNT: &str = "const f=process.argv[1];setInterval(()=>require('fs').appendFileSync(f,'.'),20);";

/// Counts in `lead`; what it starts counts in `child`, and in `orphan` in a process whose parent has
/// exited (POSIX: in a session of its own too).
const MEMBER: &str = concat!(
    "const [dir,count]=process.argv.slice(1);const {spawn}=require('child_process');const path=require('path');",
    "const o={stdio:'ignore',windowsHide:true};const at=n=>path.join(dir,n);",
    "spawn(process.execPath,['-e',count,at('child')],o);",
    "const between='const [c,f]=process.argv.slice(1);require(\"child_process\").spawn(process.execPath,[\"-e\",c,f],",
    "{stdio:\"ignore\",windowsHide:true,detached:true}).unref()';",
    "spawn(process.execPath,['-e',between,count,at('orphan')],o);",
    "setInterval(()=>require('fs').appendFileSync(at('lead'),'.'),20);",
    "for(const s of ['SIGINT','SIGTERM'])process.on(s,()=>{console.log('left:'+s);process.exit(0)});",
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
    let dir = crate::util::test_dir("pty-pause");
    let (manager, seen, _, _) = manager();
    let mut spec = node(id, MEMBER, &[&dir.to_string_lossy(), COUNT]);
    spec.time_limit = limit;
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

#[tokio::test]
async fn stopping_a_paused_member_ends_all_of_it() {
    let m = member("pause-stop", None).await;
    #[cfg(windows)]
    let tracked = m.processes();
    assert_eq!(m.manager.pause("pause-stop"), Halted::Done);
    let exit = m.manager.stop("pause-stop").await.unwrap();
    assert!(exit.stopped && !exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    assert!(!m.manager.is_paused("pause-stop"));
    // It ran again to take the polite step, like a member that was not paused.
    assert!(output(&m.seen, "pause-stop").contains("left:SIG"), "{}", output(&m.seen, "pause-stop"));
    #[cfg(windows)]
    assert!(survivors_at_exit(&tracked).await.is_empty());
    m.stands_still().await;
}

/// The time limit goes on while a member is paused, and ends it like any other.
#[tokio::test]
async fn the_time_limit_ends_a_paused_member() {
    let limit = Duration::from_secs(3600);
    let m = member("pause-limit", Some(limit)).await;
    assert_eq!(m.manager.pause("pause-limit"), Halted::Done);
    tokio::time::pause();
    tokio::time::advance(limit).await;
    tokio::time::resume();
    let (exit, _) = m.watched.wait().await;
    assert!(exit.timed_out && !exit.abandoned && exit.survivors.is_empty(), "{exit:?}");
    m.stands_still().await;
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
    m.watched.wait().await;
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
    m.watched.wait().await;
}
