//! Tests of the child process layer with real programs. Helper programs are small scripts run
//! with `node` (on PATH wherever the suite runs). The stop cases are ported from
//! packages/kernel/test/pty-exit.test.ts and worker-timeout.test.ts; the containment cases follow
//! design `stage1-process-containment.md` 7.3 and the K3 row of 8.2.
//!
//! Nothing here opens a window: the layer starts every child with `CREATE_NO_WINDOW`, the scripts
//! start theirs with `windowsHide`, and the one case that needs a new console only runs where the
//! `CI` variable is set.

use super::*;
use std::path::Path;
use std::time::Instant;

pub(crate) mod killed_parent;
mod spawn_lock;

/// Only against a test that hangs; not an assertion on how fast the product is.
const HANG_GUARD: Duration = Duration::from_secs(60);

fn node(script: &str, args: &[&str]) -> Spec {
    let mut all = vec!["-e".to_string(), script.to_string()];
    all.extend(args.iter().map(|a| a.to_string()));
    Spec::new("node", all)
}

/// The node program the layer itself would start.
fn node_path() -> PathBuf {
    match launch_for("node", &child_env(&Env::Worker(vec![]))).unwrap() {
        Launch::Direct(path) => path,
        _ => panic!("node is a program file"),
    }
}

fn registry() -> Arc<Registry> {
    Arc::new(Registry::default())
}

/// A process the test watches, pinned to its identity so a reused pid is never mistaken for it
/// (POSIX: pid and start time; Windows: an open handle). Dropping it ends the process if it still
/// runs, pass or fail.
struct Watched {
    #[cfg(unix)]
    id: contain::common::Identity,
    #[cfg(windows)]
    process: contain::windows::Process,
}

impl Watched {
    /// Must be called while `pid` runs.
    fn new(pid: u32) -> Watched {
        #[cfg(unix)]
        {
            Watched { id: contain::posix::identity_of(pid).unwrap().expect("the process runs") }
        }
        #[cfg(windows)]
        {
            Watched { process: contain::windows::Process::open(pid).expect("the process runs") }
        }
    }

    /// Ended (a zombie that was not reaped yet counts as ended).
    fn alive(&self) -> bool {
        #[cfg(unix)]
        {
            let table = contain::posix::process_table().unwrap();
            table.entries.iter().any(|e| e.pid == self.id.pid && e.start == self.id.start && !e.zombie)
        }
        #[cfg(windows)]
        {
            self.process.is_running()
        }
    }

    /// Polls a little: the forced step reaches a process a moment after it is sent.
    async fn gone(&self) -> bool {
        for _ in 0..80 {
            if !self.alive() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        !self.alive()
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        #[cfg(unix)]
        contain::posix::signal_all(&[self.id], contain::posix::Signal::Kill);
        #[cfg(windows)]
        if self.process.is_running() {
            let _ = self.process.terminate(1);
        }
    }
}

/// The grandchild installs its handlers before it writes its ready file.
const GRANDCHILD: &str =
    "process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});require('fs').writeFileSync(process.argv[1],'');setInterval(()=>{},1000)";

/// Ignores SIGTERM and starts a grandchild that ignores it too; writes both pids.
fn stubborn() -> String {
    format!(
        "const G={g:?};const fs=require('fs'),{{spawn}}=require('child_process');process.on('SIGTERM',()=>{{}});process.on('SIGHUP',()=>{{}});\
         const g=spawn(process.execPath,['-e',G,process.argv[1]+'.ready'],{{stdio:'ignore',windowsHide:true}});\
         fs.writeFileSync(process.argv[1],JSON.stringify({{child:process.pid,grandchild:g.pid}}));setInterval(()=>{{}},1000)",
        g = GRANDCHILD
    )
}

/// Exits on SIGTERM at once but leaves a grandchild that ignores it.
fn leaves_grandchild() -> String {
    format!(
        "const G={g:?};const fs=require('fs'),{{spawn}}=require('child_process');\
         const g=spawn(process.execPath,['-e',G,process.argv[1]+'.ready'],{{stdio:'ignore',windowsHide:true}});\
         fs.writeFileSync(process.argv[1],JSON.stringify({{child:process.pid,grandchild:g.pid}}));\
         process.on('SIGTERM',()=>process.exit(0));setInterval(()=>{{}},1000)",
        g = GRANDCHILD
    )
}

async fn wait_for_pids(file: &Path) -> (u32, u32) {
    let ready = PathBuf::from(format!("{}.ready", file.display()));
    for _ in 0..400 {
        if file.exists() && ready.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let pids: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    (pids["child"].as_u64().unwrap() as u32, pids["grandchild"].as_u64().unwrap() as u32)
}

#[tokio::test]
async fn a_stopped_child_reports_its_real_exit() {
    let registry = registry();
    let running = spawn_in(node("setInterval(()=>{},1000)", &[]), &registry).unwrap();
    assert_eq!(registry.count(), 1);
    let finished = running.stop().await;
    assert!(finished.stopped);
    assert!(!finished.success());
    assert_eq!(registry.count(), 0, "the slot is released once the child is gone");
    // A second stop returns the same result at once.
    assert!(running.stop().await.stopped);
}

#[cfg(unix)]
#[tokio::test]
async fn a_child_ignoring_sigterm_is_killed_after_the_grace_period_and_released_only_then() {
    let dir = crate::util::test_dir("stubborn");
    let file = dir.join("pids.json");
    let registry = registry();
    let running = spawn_in(node(&stubborn(), &[&file.to_string_lossy()]).grace(Duration::from_millis(300)), &registry).unwrap();
    let (child, grandchild) = wait_for_pids(&file).await;
    let (child, grandchild) = (Watched::new(child), Watched::new(grandchild));
    let requested = Instant::now();
    let stopping = {
        let running = running.clone();
        tokio::spawn(async move { running.stop().await })
    };
    while !stopping.is_finished() {
        assert!(requested.elapsed() < HANG_GUARD, "the stop does not end");
        // In this order: once released, it no longer runs.
        let released = registry.count() == 0;
        assert!(!(released && child.alive()), "released while the child still runs");
        tokio::task::yield_now().await;
    }
    let finished = stopping.await.unwrap();
    assert!(requested.elapsed() >= Duration::from_millis(250), "the grace period comes first");
    assert!(finished.stopped);
    assert_eq!(finished.signal, Some(9));
    assert_eq!(registry.count(), 0);
    assert!(!child.alive());
    assert!(grandchild.gone().await, "the grandchild is ended too");
}

#[cfg(unix)]
#[tokio::test]
async fn a_child_that_obeys_sigterm_leaves_no_grandchild() {
    let dir = crate::util::test_dir("leaves");
    let file = dir.join("pids.json");
    let running = spawn_in(node(&leaves_grandchild(), &[&file.to_string_lossy()]).grace(Duration::from_millis(300)), &registry()).unwrap();
    let (child, grandchild) = wait_for_pids(&file).await;
    let (child, grandchild) = (Watched::new(child), Watched::new(grandchild));
    let finished = running.stop().await;
    assert_eq!(finished.code, Some(0));
    assert!(!child.alive());
    assert!(grandchild.gone().await, "the grandchild is ended too");
}

#[cfg(unix)]
#[tokio::test]
async fn the_time_limit_ends_the_whole_group_and_says_so() {
    let dir = crate::util::test_dir("limit");
    let file = dir.join("pids.json");
    let started = Instant::now();
    let running = spawn_in(
        node(&stubborn(), &[&file.to_string_lossy()]).time_limit(Duration::from_millis(1500)).grace(Duration::from_millis(300)),
        &registry(),
    )
    .unwrap();
    let (child, grandchild) = wait_for_pids(&file).await;
    let (child, grandchild) = (Watched::new(child), Watched::new(grandchild));
    let finished = running.wait().await;
    assert!(finished.timed_out);
    assert!(!finished.stopped, "a time limit is not a user stop");
    assert!(started.elapsed() >= Duration::from_millis(1500));
    assert!(!child.alive());
    assert!(grandchild.gone().await);
}

#[tokio::test]
async fn the_time_limit_applies_on_every_system() {
    let finished =
        spawn_in(node("setInterval(()=>{},1000)", &[]).time_limit(Duration::from_millis(300)), &registry()).unwrap().wait().await;
    assert!(finished.timed_out);
    assert!(!finished.success());
}

// ---- Containment of the whole tree (design 2.1, 2.2, 2.3; K3 acceptance ①) ----------------

/// The grandchild: ignores the polite signals and appends to its probe file every 25 ms, so the
/// file only stops growing once the process is really gone (design 7.1 "存活判断").
const PROBE: &str = "process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});const fs=require('fs'),p=process.argv[2];\
                     fs.appendFileSync(p,'.');setInterval(()=>fs.appendFileSync(p,'.'),25);";

/// The child: `node child.js <how> <end> <dir>` starts the grandchild `g.js` and, once the probe
/// grows, writes `pids.json`. `how`: `same` (plain child), `detached` (POSIX `setsid`, Windows
/// `DETACHED_PROCESS`), `cmd-start` (`cmd /c start /b`, Windows), `new-console` (`cmd /c start`
/// without `/b`, Windows, CI only). `end`: `exit` (exits on its own once the probe grows and the
/// test has created `go`, so the test can pin the grandchild first),
/// `stubborn` (ignores SIGTERM, runs until killed), `obeys` (exits on SIGTERM).
const CHILD: &str = r#"
const fs=require('fs'),path=require('path'),{spawn}=require('child_process');
const [how,end,dir]=process.argv.slice(2);
const probe=path.join(dir,'probe.log'),g=path.join(dir,'g.js');
process.on('SIGHUP',()=>{});
if(end==='stubborn')process.on('SIGTERM',()=>{});
if(end==='obeys')process.on('SIGTERM',()=>process.exit(0));
let gp=null;
if(how==='same'){gp=spawn(process.execPath,[g,probe],{stdio:'ignore',windowsHide:true}).pid;}
else if(how==='detached'){const c=spawn(process.execPath,[g,probe],{stdio:'ignore',detached:true,windowsHide:true});c.unref();gp=c.pid;}
else{const b=how==='cmd-start'?'/b ':'';
  spawn(process.env.ComSpec||'cmd.exe',['/d','/s','/c','"start "" '+b+'"'+process.execPath+'" "'+g+'" "'+probe+'""'],
    {stdio:'ignore',windowsHide:true,windowsVerbatimArguments:true});}
let written=false;
setInterval(()=>{let n=0;try{n=fs.statSync(probe).size}catch{}
  if(n>=3&&!written){written=true;fs.writeFileSync(path.join(dir,'pids.json'),JSON.stringify({child:process.pid,grandchild:gp}));
    }
  if(written&&end==='exit'&&fs.existsSync(path.join(dir,'go')))process.exit(0);},20);
"#;

struct Family {
    dir: crate::util::TestDir,
}

impl Family {
    fn new(label: &str) -> Family {
        let dir = crate::util::test_dir(label);
        std::fs::write(dir.join("child.js"), CHILD).unwrap();
        std::fs::write(dir.join("g.js"), PROBE).unwrap();
        Family { dir }
    }

    fn spec(&self, how: &str, end: &str) -> Spec {
        let script = self.dir.join("child.js").to_string_lossy().into_owned();
        let dir = self.dir.to_string_lossy().into_owned();
        Spec::new("node", [script, how.to_string(), end.to_string(), dir]).cwd(self.dir.to_path_buf())
    }

    /// Lets an `exit` child end.
    fn go(&self) {
        std::fs::write(self.dir.join("go"), "").unwrap();
    }

    fn probe(&self) -> PathBuf {
        self.dir.join("probe.log")
    }

    /// Waits until the child reported that the grandchild runs; returns the pids (the grandchild's
    /// is unknown when `cmd` started it).
    async fn started(&self) -> (u32, Option<u32>) {
        let file = self.dir.join("pids.json");
        for _ in 0..800 {
            if let Ok(text) = std::fs::read_to_string(&file)
                && let Ok(pids) = serde_json::from_str::<serde_json::Value>(&text)
            {
                return (pids["child"].as_u64().unwrap() as u32, pids["grandchild"].as_u64().map(|p| p as u32));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the grandchild never started");
    }
}

/// Whether a probe file has stopped growing: three reads 150 ms apart (six times the writing
/// interval) see the same size. Polls for up to 10 s.
async fn stopped_growing(probe: &Path) -> bool {
    let size = || std::fs::metadata(probe).map(|m| m.len()).unwrap_or(0);
    let until = Instant::now() + Duration::from_secs(10);
    let mut last = size();
    let mut same = 0;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let now = size();
        if now == last {
            same += 1;
            if same == 3 {
                return true;
            }
        } else {
            same = 0;
            last = now;
        }
    }
    false
}

/// Whether something is still written to a probe file: waits for the next write, up to 10 s.
async fn still_growing(probe: &Path) -> bool {
    let size = || std::fs::metadata(probe).map(|m| m.len()).unwrap_or(0);
    let before = size();
    for _ in 0..400 {
        if size() > before {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// A grandchild left running when the child exits on its own is ended before the run is
/// reported: POSIX through the pinned group (the child is a zombie, its group id cannot be
/// reused), Windows through the Job (design 0 "B").
#[tokio::test]
async fn a_grandchild_left_behind_by_a_natural_exit_is_ended() {
    let family = Family::new("natural");
    let running = spawn_in(family.spec("same", "exit"), &registry()).unwrap();
    let (_, grandchild) = family.started().await;
    let grandchild = grandchild.map(Watched::new);
    family.go();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0), "{finished:?}");
    assert!(!finished.stopped && !finished.timed_out);
    assert!(stopped_growing(&family.probe()).await, "the grandchild is gone when the run is reported");
    if let Some(grandchild) = grandchild {
        assert!(grandchild.gone().await);
    }
}

/// POSIX `setsid` grandchild (it leaves the child's process group and session): a stop finds it
/// through the child's subtree before the child goes, and ends it.
#[tokio::test]
async fn a_detached_grandchild_is_ended_when_the_child_is_stopped() {
    let family = Family::new("detached-stop");
    let running = spawn_in(family.spec("detached", "stubborn").grace(Duration::from_millis(300)), &registry()).unwrap();
    let (child, grandchild) = family.started().await;
    let grandchild = Watched::new(grandchild.unwrap());
    #[cfg(unix)]
    {
        let table = contain::posix::process_table().unwrap();
        let entry = |pid: u32| *table.entries.iter().find(|e| e.pid == pid).unwrap();
        assert_ne!(entry(grandchild.id.pid).pgid, entry(child).pgid, "the grandchild left the child's group");
        if cfg!(target_os = "linux") {
            assert_ne!(entry(grandchild.id.pid).sid, entry(child).sid, "and its session");
        }
    }
    let _ = child;
    let finished = running.stop().await;
    assert!(finished.stopped);
    assert!(grandchild.gone().await, "the detached grandchild is ended with the tree");
    assert!(stopped_growing(&family.probe()).await);
}

/// Same with the time limit, and a child that obeys the polite step: it is gone before the
/// forced step, its detached grandchild is still found and ended.
#[tokio::test]
async fn a_detached_grandchild_is_ended_when_the_time_limit_hits() {
    let family = Family::new("detached-limit");
    let running =
        spawn_in(family.spec("detached", "obeys").time_limit(Duration::from_millis(1500)).grace(Duration::from_millis(300)), &registry())
            .unwrap();
    let (_, grandchild) = family.started().await;
    let grandchild = Watched::new(grandchild.unwrap());
    let finished = running.wait().await;
    assert!(finished.timed_out);
    assert!(grandchild.gone().await, "the detached grandchild is ended with the tree");
    assert!(stopped_growing(&family.probe()).await);
}

/// Windows: a detached grandchild whose parent already exited is out of reach of a walk over
/// parent ids (design 1.2 D, experiment 2), but in the Job.
#[cfg(windows)]
#[tokio::test]
async fn a_windows_grandchild_whose_parent_exited_is_ended() {
    let family = Family::new("win-orphan");
    let running = spawn_in(family.spec("detached", "exit"), &registry()).unwrap();
    let (_, grandchild) = family.started().await;
    let grandchild = Watched::new(grandchild.unwrap());
    family.go();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0));
    assert!(grandchild.gone().await);
    assert!(stopped_growing(&family.probe()).await);
}

/// Windows: `cmd /c start /b` (the case `taskkill /T` could not reach, design 1.2 D) — the
/// grandchild's parent `cmd` exits at once, the child exits on its own.
#[cfg(windows)]
#[tokio::test]
async fn a_windows_grandchild_started_through_cmd_start_is_ended() {
    let family = Family::new("win-start");
    let running = spawn_in(family.spec("cmd-start", "exit"), &registry()).unwrap();
    family.started().await;
    family.go();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0));
    assert!(stopped_growing(&family.probe()).await, "the grandchild is gone when the run is reported");
}

/// Windows: the same through a stop, with a child that keeps running.
#[cfg(windows)]
#[tokio::test]
async fn a_windows_grandchild_started_through_cmd_start_is_ended_on_stop() {
    let family = Family::new("win-start-stop");
    let running = spawn_in(family.spec("cmd-start", "stubborn"), &registry()).unwrap();
    family.started().await;
    assert!(still_growing(&family.probe()).await);
    assert!(running.stop().await.stopped);
    assert!(stopped_growing(&family.probe()).await);
}

/// Windows: a grandchild in a new console (`cmd /c start` without `/b`). That opens a console
/// window, so it only runs where `CI` is set (a runner, not someone's desktop).
#[cfg(windows)]
#[tokio::test]
async fn a_windows_grandchild_in_a_new_console_is_ended() {
    if std::env::var_os("CI").is_none() {
        return;
    }
    let family = Family::new("win-console");
    let running = spawn_in(family.spec("new-console", "exit"), &registry()).unwrap();
    family.started().await;
    family.go();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0));
    assert!(stopped_growing(&family.probe()).await);
}

/// Design 6: a process that works in the same folder but is not the child's descendant is never
/// signalled, also when the child's tree is stopped.
#[tokio::test]
async fn an_outsider_working_in_the_same_folder_is_left_alone() {
    let family = Family::new("outsider");
    let outsider_probe = family.dir.join("outsider.log");
    let mut outsider = std::process::Command::new(node_path());
    outsider
        .arg(family.dir.join("g.js"))
        .arg(&outsider_probe)
        .current_dir(&*family.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut outsider, contain::windows::CREATE_NO_WINDOW);
    let mut outsider = outsider.spawn().unwrap();
    struct EndOutsider<'a>(&'a mut std::process::Child);
    impl Drop for EndOutsider<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let outsider = EndOutsider(&mut outsider);
    let running = spawn_in(family.spec("detached", "stubborn").grace(Duration::from_millis(300)), &registry()).unwrap();
    family.started().await;
    assert!(running.stop().await.stopped);
    assert!(stopped_growing(&family.probe()).await, "the child's tree is gone");
    assert!(still_growing(&outsider_probe).await, "the outsider still runs");
    assert!(outsider.0.try_wait().unwrap().is_none());
}

/// A helper that answers: it ignores the polite signals, says `ready` once that is set up, then
/// writes one `pong` line for every line it reads, until its input closes.
#[cfg(unix)]
const ANSWERS: &str = r"process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});let b='';
process.stdin.on('data',d=>{b+=d;let i;while((i=b.indexOf('\n'))>=0){b=b.slice(i+1);process.stdout.write('pong\n');}});
process.stdout.write('ready\n');";

/// A running [`ANSWERS`] helper, the test's own direct child (never reaped behind its back, so its
/// pid cannot be reused while the test holds it). Dropping it ends it.
#[cfg(unix)]
struct Answering {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

#[cfg(unix)]
impl Answering {
    /// Starts the helper and returns once it said `ready`: from then on it runs node code.
    fn start(dir: &Path) -> Answering {
        let mut child = std::process::Command::new(node_path())
            .arg("-e")
            .arg(ANSWERS)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut helper = Answering { child, input, output };
        assert_eq!(helper.line().as_deref(), Some("ready"), "the helper started");
        helper
    }

    /// The next line the helper wrote; `None` once its output closed (it ended).
    fn line(&mut self) -> Option<String> {
        let mut text = String::new();
        match std::io::BufRead::read_line(&mut self.output, &mut text) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(text.trim_end().to_string()),
        }
    }

    /// Whether the helper still runs code, asked after the fact: a process that was sent `SIGKILL`
    /// before this call cannot read the question and answer, its output closes instead. No clock.
    fn answers(&mut self) -> bool {
        use std::io::Write;
        self.input.write_all(b"ping\n").is_ok() && self.input.flush().is_ok() && self.line().as_deref() == Some("pong")
    }
}

#[cfg(unix)]
impl Drop for Answering {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Design 5 (PID reuse): a descendant remembered from a scan is only signalled while its pid still
/// names the same process. Here the remembered identity of a pid that "now belongs to someone
/// else" is simulated with a start time that does not match: that process survives the forced
/// step, while the same pid with its real start time is ended. Both helpers are checked by events,
/// not by a time window: each says `ready` before the kill; afterwards the ended one's output
/// closes, and the other answers a question asked only after the forced step was sent (a process
/// sent `SIGKILL` runs no more of its own code, so it could not answer).
#[cfg(unix)]
#[tokio::test]
async fn a_remembered_descendant_whose_pid_was_reused_is_not_signalled() {
    let dir = crate::util::test_dir("reuse");
    let (mut reused, mut real) = (Answering::start(&dir), Answering::start(&dir));
    let reused_id = contain::posix::identity_of(reused.child.id()).unwrap().unwrap();
    let real_id = contain::posix::identity_of(real.child.id()).unwrap().unwrap();
    let real_watch = Watched::new(real.child.id());
    let mut command = std::process::Command::new(node_path());
    command.arg("-e").arg("setInterval(()=>{},1000)").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let (_child, tree) = start_contained(command).unwrap();
    // The earlier process with this pid started before this one: same pid, other start time.
    tree.remember(contain::common::Identity::new(reused_id.pid, contain::common::StartTime(reused_id.start.0 - 1)));
    tree.remember(real_id);
    tree.kill_all();
    tree.wait_exit();
    tree.release();
    crate::containment::unregister_child(tree.pid());
    assert!(real_watch.gone().await, "the remembered process itself is ended");
    assert_eq!(real.line(), None, "its output closed");
    assert_eq!(std::os::unix::process::ExitStatusExt::signal(&real.child.wait().unwrap()), Some(9), "by the forced step");
    assert!(reused.answers(), "a process that only shares the pid is not");
    assert_eq!(contain::posix::identity_of(reused.child.id()).unwrap(), Some(reused_id), "and it is the same process");
    // Released: the child was reaped, the tree refuses to signal anything more.
    assert!(!tree.pause(true));
}

/// After the run is reported the child is released (POSIX: reaped) and nothing is signalled
/// through it any more; its pid is no longer listed as the layer's.
#[tokio::test]
async fn a_finished_run_signals_nothing_more() {
    let running = spawn_in(node("", &[]), &registry()).unwrap();
    let pid = running.pid().unwrap();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0));
    assert!(!child_pids().contains(&pid));
    assert!(!crate::containment::is_known_child(pid));
    assert!(!running.pause());
    assert!(!running.resume());
    assert_eq!(running.stop().await.code, Some(0), "a stop after the end changes nothing");
}

/// A running process-layer child is registered in containment's known-children table and removed
/// once its tree is released.
#[tokio::test]
async fn a_running_child_is_in_the_known_table_and_removed_when_it_ends() {
    let running = spawn_in(node("setInterval(() => {}, 1000);", &[]), &registry()).unwrap();
    let pid = running.pid().unwrap();
    assert!(crate::containment::is_known_child(pid));
    assert!(child_pids().contains(&pid));
    let finished = running.stop().await;
    assert!(finished.stopped);
    assert!(!crate::containment::is_known_child(pid));
    assert!(!child_pids().contains(&pid));
}

/// Design 5 "结构性约束" (K3 acceptance ②): outside `crates/contain`, the kernel's product code
/// never signals or ends a process by id; it goes through `contain`'s handle and identity types.
/// Test code (`tests.rs`, `*_tests.rs`, and everything after a file's `#[cfg(test)] mod`) is not
/// product code and may clean up after itself.
#[test]
fn nothing_outside_the_contain_crate_signals_a_process_by_id() {
    let forbidden = regex::Regex::new(r"(^|[^.\w])kill\(|killpg\(|taskkill|TerminateProcess|sys::signal::").unwrap();
    let mut found = Vec::new();
    let mut stack = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut files = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name == "tests.rs" || name.ends_with("_tests.rs") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                if line.trim() == "#[cfg(test)]" && lines.get(n + 1).is_some_and(|next| next.trim_start().starts_with("mod ")) {
                    break;
                }
                let code = line.split("//").next().unwrap_or("");
                if forbidden.is_match(code) {
                    found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
                }
            }
        }
    }
    assert!(files > 50, "the source tree was found");
    assert!(found.is_empty(), "signals by process id outside crates/contain:\n{}", found.join("\n"));
}

#[tokio::test]
async fn writing_to_a_child_that_closed_its_input_is_harmless() {
    // node keeps the pipe itself open when it closes its input (seen on Windows): the writes wait until the
    // child has ended, by itself, and are refused then.
    let running =
        spawn_in(node("process.stdin.destroy();process.stdout.write('ready');setTimeout(()=>{},1500)", &[]).with_stdin(), &registry())
            .unwrap();
    let writes = async {
        let mut refused = 0;
        for _ in 0..50 {
            if !running.write(&[b'x'; 65536]).await {
                refused += 1;
            }
        }
        refused
    };
    let refused = tokio::time::timeout(HANG_GUARD, writes).await.expect("the writes still wait though the child should have ended");
    assert!(refused > 0, "writes after the input closed are refused, not panics");
    let finished = running.stop().await;
    assert_eq!(finished.stdout, "ready");
    // Writing after the exit is refused too.
    assert!(!running.write(b"late").await);
}

#[tokio::test]
async fn input_reaches_the_child() {
    let running = spawn_in(
        node("let s='';process.stdin.on('data',d=>s+=d);process.stdin.on('end',()=>process.stdout.write(s.toUpperCase()))", &[])
            .with_stdin(),
        &registry(),
    )
    .unwrap();
    assert!(running.write("hello 终端".as_bytes()).await);
    running.close_input().await;
    let finished = running.wait().await;
    assert_eq!(finished.stdout, "HELLO 终端");
    assert!(finished.success());
}

/// Same idea as worker-env.test.ts "终端进程实际收到的环境不含内核专用变量": the real child
/// sees no kernel variables (containment ones included) and does see the user's and the patch.
#[tokio::test]
async fn the_child_environment_has_no_kernel_variables() {
    let mut base: Vec<(String, String)> =
        std::env::vars().filter(|(k, _)| ["PATH", "SYSTEMROOT", "PATHEXT"].contains(&k.to_ascii_uppercase().as_str())).collect();
    base.extend([
        ("PORT".into(), "45678".into()),
        ("ELECTRON_RUN_AS_NODE".into(), "1".into()),
        ("AF_KERNEL_BIN".into(), "/k".into()),
        ("AGENT_OFFICE_CONTAIN_TOKEN".into(), "ffffffffffffffffffffffffffffffff".into()),
        ("AGENT_OFFICE_SHIM_KEY".into(), "00".into()),
        ("AF_ENV_PROBE".into(), "kept".into()),
    ]);
    // Env::Exact skips the filter, so build what Env::Worker would give from this base.
    let filtered = env::worker_env(
        base.into_iter().map(|(k, v)| (k.into(), v.into())),
        &vec![("AGENT_OFFICE_ROLE".into(), Some("worker".into()))],
        cfg!(windows),
    );
    let exact = filtered.into_iter().map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap())).collect();
    let finished = run_in(node("process.stdout.write(JSON.stringify(process.env))", &[]).env(Env::Exact(exact)), &registry()).await;
    let seen: serde_json::Value = serde_json::from_str(&finished.stdout).unwrap();
    for gone in ["PORT", "ELECTRON_RUN_AS_NODE", "AF_KERNEL_BIN", "AGENT_OFFICE_CONTAIN_TOKEN", "AGENT_OFFICE_SHIM_KEY"] {
        assert_eq!(seen.get(gone), None, "{gone}");
    }
    assert_eq!(seen["AF_ENV_PROBE"], "kept");
    assert_eq!(seen["AGENT_OFFICE_ROLE"], "worker");
}

/// `Env::Exact` (the allow-list used for checks) gives the child exactly the listed variables.
#[tokio::test]
async fn an_exact_environment_is_exactly_the_list() {
    let mut exact: Vec<(String, String)> =
        std::env::vars().filter(|(k, _)| ["PATH", "SYSTEMROOT"].contains(&k.to_ascii_uppercase().as_str())).collect();
    exact.push(("AF_EXACT_PROBE".into(), "1".into()));
    let mut expected: Vec<String> = exact.iter().map(|(k, _)| k.to_ascii_uppercase()).collect();
    let finished =
        run_in(node("process.stdout.write(JSON.stringify(Object.keys(process.env)))", &[]).env(Env::Exact(exact)), &registry()).await;
    let mut seen: Vec<String> =
        serde_json::from_str::<Vec<String>>(&finished.stdout).unwrap().into_iter().map(|k| k.to_ascii_uppercase()).collect();
    // The system itself adds a few names to every new process, whatever its parent passes: on
    // Windows the hidden `=C:` drive entries, on macOS CoreFoundation's
    // `__CF_USER_TEXT_ENCODING` (seen on macos-15-intel). None of them comes from the kernel.
    seen.retain(|k| !k.starts_with('=') && k != "__CF_USER_TEXT_ENCODING");
    seen.sort();
    expected.sort();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn worker_env_comes_from_the_kernel_environment() {
    // The test process has no session token in its environment, and neither does the kernel:
    // the token is created in memory (access.rs). This checks the patch reaches the child.
    let finished = run_in(
        node("process.stdout.write(process.env.AF_PATCH_PROBE||'')", &[])
            .env(Env::Worker(vec![("AF_PATCH_PROBE".into(), Some("yes".into()))])),
        &registry(),
    )
    .await;
    assert_eq!(finished.stdout, "yes");
}

#[tokio::test]
async fn arguments_are_never_interpreted_by_a_shell() {
    let tricky = ["$(echo pwned)", "a;b", "`id`", "x && y", "100%", "\"quoted\"", "*", "~"];
    let finished = run_in(node("process.stdout.write(JSON.stringify(process.argv.slice(1)))", &tricky), &registry()).await;
    let seen: Vec<String> = serde_json::from_str(&finished.stdout).unwrap();
    assert_eq!(seen, tricky);
}

#[tokio::test]
async fn output_is_bounded_and_split_characters_survive() {
    let finished = run_in(
        node("const b=Buffer.from('一'.repeat(100000));process.stdout.write(b.subarray(0,1));setTimeout(()=>process.stdout.write(b.subarray(1)),50)", &[])
            .output(Output::Capture(10_001)),
        &registry(),
    )
    .await;
    assert!(finished.truncated);
    assert!(finished.stdout.len() <= 10_001);
    assert_eq!(finished.stdout, "一".repeat(3333), "the cut character at the end is dropped");

    let pieces = Arc::new(Mutex::new(String::new()));
    let sink: OutputSink = {
        let pieces = pieces.clone();
        Arc::new(move |text: &str| pieces.lock().unwrap().push_str(text))
    };
    let finished = run_in(
        node(
            "const b=Buffer.from('终端✓');process.stdout.write(b.subarray(0,1));setTimeout(()=>process.stdout.write(b.subarray(1)),50)",
            &[],
        )
        .output(Output::Stream(sink)),
        &registry(),
    )
    .await;
    assert!(finished.success());
    assert_eq!(*pieces.lock().unwrap(), "终端✓");
}

#[tokio::test]
async fn a_missing_program_is_an_error_not_a_panic() {
    let error = spawn_in(Spec::new("af-no-such-program-here", Vec::<String>::new()), &registry()).err().unwrap();
    assert!(matches!(error, SpawnError::Resolve(ResolveError::NotFound(_))), "{error}");
    let error = spawn_in(node("", &[]).cwd(std::env::temp_dir().join("af-no-such-folder")), &registry()).err().unwrap();
    assert!(matches!(error, SpawnError::Start(_)), "{error}");
}

#[tokio::test]
async fn shutdown_stops_every_child() {
    let registry = registry();
    let a = spawn_in(node("setInterval(()=>{},1000)", &[]), &registry).unwrap();
    let b =
        spawn_in(node("process.on('SIGTERM',()=>{});setInterval(()=>{},1000)", &[]).grace(Duration::from_millis(200)), &registry).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(registry.count(), 2);
    assert_eq!(registry.stop_all(Duration::from_secs(5)).await, 0);
    assert!(a.finished().is_some() && b.finished().is_some());
}

#[tokio::test]
async fn worker_time_limits_are_clamped_like_the_typescript_kernel() {
    assert_eq!(clamp_worker_timeout(5.0), Duration::from_secs(30));
    assert_eq!(clamp_worker_timeout(600.0), Duration::from_secs(600));
    assert_eq!(clamp_worker_timeout(1e9), Duration::from_secs(7200));
    assert_eq!(clamp_worker_timeout(f64::NAN), Duration::from_secs(30));
}

#[test]
fn pipe_shim_decision_only_enables_subtree_specs_on_linux() {
    assert!(!Spec::new("git", ["status"]).contain_subtree);
    assert!(Spec::new("claude", ["-p", "hi"]).contain_subtree().contain_subtree);

    assert_eq!(pipe_shim_decision(false, true, true), ShimDecision::Direct);
    assert_eq!(pipe_shim_decision(false, false, true), ShimDecision::Direct);
    assert_eq!(pipe_shim_decision(true, false, true), ShimDecision::Direct);
    assert_eq!(pipe_shim_decision(true, false, false), ShimDecision::Direct);
    assert_eq!(pipe_shim_decision(true, true, true), ShimDecision::PipeShim);
    assert_eq!(pipe_shim_decision(true, true, false), ShimDecision::DegradedNoControl);

    let messages = [
        PipeShimFallback::NoControlServer.warn_message(),
        PipeShimFallback::PrepareFailed.warn_message(),
        PipeShimFallback::AuthFailed.warn_message(),
    ];
    assert!(messages.iter().all(|m| !m.is_empty()));
    assert_ne!(messages[0], messages[1]);
    assert_ne!(messages[1], messages[2]);
    assert_ne!(messages[0], messages[2]);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_pipe_shim_runs_command_preserves_output_and_clears_known_table() {
    let reg = registry();
    let script = "process.stdout.write(JSON.stringify({marker:'PIPE_SHIM_MARKER',addr:process.env.AGENT_OFFICE_SHIM_ADDR??null,key:process.env.AGENT_OFFICE_SHIM_KEY??null})+'\\n');process.exit(7);";
    let running = spawn_in(node(script, &[]).contain_subtree(), &reg).unwrap();
    #[cfg(target_os = "linux")]
    let expected_containment = contain::common::Containment::Subreaper;
    #[cfg(not(target_os = "linux"))]
    let expected_containment = contain::common::Containment::Group;
    assert_eq!(running.containment(), expected_containment);
    let pid = running.pid().unwrap();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(7));
    assert!(!finished.timed_out && !finished.stopped);
    // `StripTestShimHeader` removes libtest's `\nrunning 1 test\n` banner from the test shim's
    // stdout so unit tests observe the same clean child output as production binaries.
    assert!(!finished.stdout.contains("running 1 test"), "libtest header leaked: {:?}", finished.stdout);
    let parsed: serde_json::Value = serde_json::from_str(finished.stdout.trim())
        .unwrap_or_else(|e| panic!("expected clean JSON stdout, got {:?}: {e}", finished.stdout));
    assert_eq!(parsed["marker"], "PIPE_SHIM_MARKER");
    assert!(parsed["addr"].is_null(), "SHIM_ADDR_ENV leaked to CLI");
    assert!(parsed["key"].is_null(), "SHIM_KEY_ENV leaked to CLI");
    assert!(!crate::containment::is_known_child(pid));
}

#[cfg(unix)]
#[tokio::test]
async fn unix_pipe_shim_kills_setsid_grandchild_on_release() {
    let dir = crate::util::test_dir("pipe-shim-setsid");
    let pid_file = dir.join("grandchild.pid");
    let script = "const fs=require('fs'),cp=require('child_process');const c=cp.spawn('sleep',['60'],{detached:true,stdio:'ignore'});c.unref();fs.writeFileSync(process.argv[1],String(c.pid));process.exit(0);";
    let running = spawn_in(node(script, &[pid_file.to_str().unwrap()]).contain_subtree(), &registry()).unwrap();
    #[cfg(target_os = "linux")]
    let expected_containment = contain::common::Containment::Subreaper;
    #[cfg(not(target_os = "linux"))]
    let expected_containment = contain::common::Containment::Group;
    assert_eq!(running.containment(), expected_containment);
    let pid = running.pid().unwrap();
    let finished = running.wait().await;
    assert_eq!(finished.code, Some(0));
    let grandchild: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let alive = contain::posix::process_table().unwrap().entries.iter().any(|e| e.pid == grandchild && !e.zombie);
    assert!(!alive, "setsid grandchild {grandchild} survived release");
    assert!(!crate::containment::is_known_child(pid));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_pipe_shim_degrades_when_control_server_unavailable() {
    let reg = registry();
    let running = spawn_in_with_pipe_shim(node("process.stdout.write('DEGRADED_OK')", &[]).contain_subtree(), &reg, Ok(None)).unwrap();
    assert_eq!(running.containment(), contain::common::Containment::Degraded);
    let pid = running.pid().unwrap();
    let finished = running.wait().await;
    assert!(finished.success());
    assert_eq!(finished.stdout, "DEGRADED_OK");
    assert!(!crate::containment::is_known_child(pid));
}

#[tokio::test]
async fn strip_test_shim_header_removes_only_exact_libtest_banner() {
    use tokio::io::AsyncReadExt;

    async fn read_all(input: &[u8], chunk_limit: usize) -> String {
        struct Chunked<'a> {
            rest: &'a [u8],
            limit: usize,
        }
        impl tokio::io::AsyncRead for Chunked<'_> {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                let n = self.rest.len().min(self.limit).min(buf.remaining());
                buf.put_slice(&self.rest[..n]);
                self.rest = &self.rest[n..];
                std::task::Poll::Ready(Ok(()))
            }
        }
        let mut reader = StripTestShimHeader::new(Chunked { rest: input, limit: chunk_limit });
        let mut out = String::new();
        reader.read_to_string(&mut out).await.unwrap();
        out
    }

    let payload = "{\"type\":\"result\",\"subtype\":\"success\"}\n";
    let with_banner = format!("\nrunning 1 test\n{payload}");
    for chunk in [1, 3, 16, 1024] {
        assert_eq!(read_all(with_banner.as_bytes(), chunk).await, payload, "chunk={chunk}");
    }
    assert_eq!(read_all(b"\nrunning 1 test\n", 1).await, "");
    assert_eq!(read_all(b"\nrunning 1 test\n\nrunning 1 test\n", 4).await, "\nrunning 1 test\n");
    assert_eq!(read_all(payload.as_bytes(), 1).await, payload);
    assert_eq!(read_all(b"\nrunning ", 2).await, "\nrunning ");
    assert_eq!(read_all(b"", 1).await, "");
}

#[tokio::test]
async fn dropping_spawn_in_async_mid_flight_ends_child_and_clears_known() {
    let reg = registry();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<(u32, Watched)>();
    let (proceed_tx, proceed_rx) = std::sync::mpsc::channel::<()>();

    let spec = node("setInterval(() => {}, 60_000)", &[]);
    let reg_for_task = reg.clone();
    let mut spawn_fut = Box::pin(spawn_in_async_with(spec, &reg_for_task, move |spec| {
        let (child, tree) = start_child(spec)?;
        let pid = tree.pid();
        let watched = Watched::new(pid);
        let _ = started_tx.send((pid, watched));
        let _ = proceed_rx.recv();
        Ok((child, tree))
    }));

    // Poll once so `spawn_blocking` starts running `starter`.
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    assert!(spawn_fut.as_mut().poll(&mut cx).is_pending());

    let (pid, watched) =
        tokio::task::spawn_blocking(move || started_rx.recv_timeout(Duration::from_secs(10))).await.unwrap().expect("child should start");
    assert!(watched.alive());
    assert!(crate::containment::is_known_child(pid));

    // Drop the future while `starter` is still blocked, then unblock `starter`.
    drop(spawn_fut);
    let _ = proceed_tx.send(());

    assert!(watched.gone().await, "cancelled spawn child {pid} should be terminated");
    for _ in 0..80 {
        if !crate::containment::is_known_child(pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!crate::containment::is_known_child(pid), "cancelled spawn child {pid} leaked in KNOWN");
}

#[tokio::test]
async fn stop_all_with_zero_deadline_still_sends_stop_signal() {
    let reg = registry();
    let running = spawn_in(node("setInterval(() => {}, 60_000)", &[]), &reg).unwrap();
    let started = Instant::now();
    let _ = reg.stop_all(Duration::ZERO).await;
    assert!(started.elapsed() < Duration::from_secs(2), "zero-deadline stop_all must not wait");
    let finished = tokio::time::timeout(Duration::from_secs(10), running.wait())
        .await
        .expect("child must receive stop signal and exit even when stop_all deadline is zero");
    assert!(finished.stopped, "child should report stopped=true after zero-deadline stop_all");
}

async fn run_in(spec: Spec, registry: &Arc<Registry>) -> Arc<Finished> {
    spawn_in(spec, registry).unwrap().wait().await
}

// TS: exit-confirm.test.ts — child_process：组长自然退出后，同进程组的后台写入进程在 onClosed 之前已被结束
#[cfg(unix)]
#[tokio::test]
async fn same_group_grandchild_is_already_dead_when_wait_returns() {
    let family = Family::new("natural-immediate");
    let running = spawn_in(family.spec("same", "exit"), &registry()).unwrap();
    let (_, grandchild) = family.started().await;
    let grandchild = Watched::new(grandchild.expect("grandchild pid"));
    family.go();
    let finished = running.wait().await;
    // Immediately upon wait() returning, the background writer must already be dead.
    let alive_at_close = grandchild.alive();
    let size_at_close = std::fs::metadata(family.probe()).map(|m| m.len()).unwrap_or(0);
    assert_eq!(finished.code, Some(0), "{finished:?}");
    assert!(!alive_at_close, "same-group background writer must already be dead when wait() returns");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let size_later = std::fs::metadata(family.probe()).map(|m| m.len()).unwrap_or(0);
    assert_eq!(size_later, size_at_close, "probe file must not grow after wait() returned");
}

// TS: program-launch.test.ts — Windows arguments: the C runtime gets back exactly what was quoted
// TS: program-launch.test.ts — child_process: a prompt with line breaks, quotes and cmd.exe characters reaches an installed CLI byte for byte
#[tokio::test]
async fn prompt_with_line_breaks_quotes_and_special_chars_reaches_cli_byte_for_byte() {
    let dir = crate::util::test_dir("proc-argv-exact");
    let out = dir.join("argv.json");
    let rec = dir.join("rec.cjs");
    std::fs::write(
        &rec,
        format!(
            "require('fs').writeFileSync({}, JSON.stringify(process.argv.slice(2)));\n",
            serde_json::to_string(&out.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();

    const PROMPT: &str =
        "写入 src/core.ts\n第二行: \"quoted\" & | < > ^ % ! (x) 100% !VAR! %PATH%\r\nemoji 👨\u{200d}💻 tab\there \\\"\\ trailing\\";
    let args = ["-p", PROMPT, "\"starts and ends with quotes\"", "", "C:\\dir\\", "plain"];

    #[cfg(windows)]
    let program = {
        let shim = dir.join("fake-cli.cmd");
        let content = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\rec.cjs\" %*\r\n";
        std::fs::write(&shim, content).unwrap();
        shim
    };
    #[cfg(unix)]
    let program = {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-cli");
        std::fs::write(&script, format!("#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n", node_path().display(), rec.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    };

    let spec = Spec::new(program.to_string_lossy().into_owned(), args.iter().copied()).cwd(dir.to_path_buf());
    let finished = run_in(spec, &registry()).await;
    assert_eq!(finished.code, Some(0), "stdout={} stderr={}", finished.stdout, finished.stderr);
    let got: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(got, args);
}

// TS: program-launch.test.ts — Windows: a batch file that is not an npm shim refuses arguments cmd.exe would change, and runs nothing
#[cfg(windows)]
#[tokio::test]
async fn non_shim_batch_refuses_newline_arguments_and_quotes_safe_ones() {
    let dir = crate::util::test_dir("proc-batch-policy");
    let marker = dir.join("marker.txt");
    let bat = dir.join("tool.bat");
    std::fs::write(&bat, format!("@echo off\r\necho %* > \"{}\"\r\n", marker.display())).unwrap();

    let bad = Spec::new(bat.to_string_lossy().into_owned(), ["-p", "line one\nline two"]).cwd(dir.to_path_buf());
    let Err(err) = spawn_in(bad, &registry()) else { panic!("expected Quote error") };
    assert!(matches!(err, SpawnError::Quote(_)), "expected Quote error, got {err:?}");
    assert!(!marker.exists(), "refused batch file must not run");

    let ok = Spec::new(bat.to_string_lossy().into_owned(), ["install", "a&b"]).cwd(dir.to_path_buf());
    let finished = run_in(ok, &registry()).await;
    assert_eq!(finished.code, Some(0), "{finished:?}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "\"install\" \"a&b\"");
}

#[cfg(windows)]
#[test]
fn spawn_refuses_a_command_line_over_budget() {
    let big = "a".repeat(33_000);
    let spec = Spec::new(node_path().to_string_lossy().into_owned(), [big]);
    let Err(err) = spawn(spec) else { panic!("expected CommandLineTooLong") };
    assert!(matches!(err, SpawnError::CommandLineTooLong(_)), "expected CommandLineTooLong, got: {err:?}");
}

#[cfg(windows)]
#[tokio::test]
async fn spawn_uses_std_quoting_budget_for_unspaced_program() {
    let cmd_path = super::windows_cmd::cmd_exe(std::env::var_os("SystemRoot").as_deref());
    let cmd_str = cmd_path.to_string_lossy().into_owned();
    // Pick an input whose portable-pty length is exactly WINDOWS_COMMAND_LINE_BUDGET (32,000),
    // so std::process::Command length is 32,002 (over budget by the 2 argv[0] quotes).
    let base = super::cmdline::windows_command_line_units(&cmd_str, &["/c", "a"]);
    let arg = format!("a{}", "a".repeat(super::cmdline::WINDOWS_COMMAND_LINE_BUDGET - base));
    assert_eq!(super::cmdline::windows_command_line_units(&cmd_str, &["/c", arg.as_str()]), super::cmdline::WINDOWS_COMMAND_LINE_BUDGET);
    assert_eq!(
        super::cmdline::windows_std_command_line_units(&cmd_str, &["/c", arg.as_str()]),
        super::cmdline::WINDOWS_COMMAND_LINE_BUDGET + 2
    );

    let spec = Spec::new(cmd_str, ["/c", arg.as_str()]);
    match spawn_in(spec, &registry()) {
        Err(SpawnError::CommandLineTooLong(too_long)) => {
            assert_eq!(too_long.units, super::cmdline::WINDOWS_COMMAND_LINE_BUDGET + 2);
            assert_eq!(too_long.limit, super::cmdline::WINDOWS_COMMAND_LINE_BUDGET);
        }
        Err(other) => panic!("expected CommandLineTooLong, got: {other:?}"),
        Ok(running) => {
            running.stop().await;
            panic!("expected CommandLineTooLong under std quoting, but spawn succeeded");
        }
    }
}

/// Both sides of the limit through the layer: at it the program gets the whole argument, one byte more is
/// refused before anything starts.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_argument_at_the_linux_limit_arrives_and_one_byte_more_is_refused() {
    let with = |bytes: usize| node("process.stdout.write(String(process.argv[1].length))", &[&"a".repeat(bytes)]);
    let finished = run_in(with(cmdline::LINUX_ARG_MAX_BYTES), &registry()).await;
    assert_eq!((finished.code, finished.stdout.as_str()), (Some(0), "131071"), "{finished:?}");
    let Err(SpawnError::CommandLineTooLong(too_long)) = spawn_in(with(cmdline::LINUX_ARG_MAX_BYTES + 1), &registry()) else {
        panic!("expected CommandLineTooLong");
    };
    assert_eq!(too_long, cmdline::TooLong { units: 131_072, limit: cmdline::LINUX_ARG_MAX_BYTES });
}

/// Arguments that each fit and together do not: only the system can tell, and its answer is the same marker.
#[cfg(unix)]
#[test]
fn what_the_system_calls_too_long_is_marked_as_that() {
    let many = vec!["a".repeat(100_000); 100];
    let Err(err) = spawn_in(Spec::new("node", many), &registry()) else { panic!("expected CommandLineTooLong") };
    assert!(matches!(err, SpawnError::CommandLineTooLong(cmdline::TooLong { limit: 0, .. })), "{err:?}");
}

/// Polls once.
async fn still_waits<F: Future + Unpin>(work: &mut F) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *work).poll(cx).is_pending())).await
}

/// The child has exited and something still holds the reading end of its input, full and unread: the write
/// ends all the same. The duplex stands for that pipe.
#[tokio::test]
async fn a_write_nobody_reads_ends_with_the_child() {
    let (mut pipe, _held) = tokio::io::duplex(16);
    let (over, mut seen) = watch::channel(false);
    let mut write = Box::pin(write_until_over(&mut pipe, &[b'x'; 64], &mut seen));
    assert!(still_waits(&mut write).await, "the pipe is full");
    over.send_replace(true);
    let ended = tokio::time::timeout(HANG_GUARD, write).await.expect("the write went on after the child had exited");
    assert_eq!(ended.unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
}

/// Whoever stops a child may be the one who was writing to it and is not at it now: the run is reported
/// without waiting for that write.
#[tokio::test]
async fn a_run_is_reported_while_a_write_is_left_lying() {
    let running = spawn_in(node("process.stdout.write('up');setInterval(()=>{},1000)", &[]).with_stdin(), &registry()).unwrap();
    let much = vec![b'x'; 4 * 1024 * 1024];
    let mut write = Box::pin(running.write(&much));
    assert!(still_waits(&mut write).await, "more than any pipe holds");
    let finished = tokio::time::timeout(HANG_GUARD, running.stop()).await.expect("the stop waited for the write");
    assert!(finished.stopped, "{finished:?}");
    assert!(!tokio::time::timeout(HANG_GUARD, write).await.expect("the write ends too"));
}

/// What ends that write is told by the run itself, once its child has exited and not before.
#[tokio::test]
async fn a_run_tells_its_writers_that_its_child_has_exited() {
    let running = spawn_in(node("process.stdin.once('data',()=>process.exit(0))", &[]).with_stdin(), &registry()).unwrap();
    let mut over = running.control.input_over.subscribe();
    assert!(!*over.borrow(), "still running");
    assert!(running.write(b"x").await);
    tokio::time::timeout(HANG_GUARD, over.wait_for(|over| *over)).await.expect("the writers were never told").unwrap();
    tokio::time::timeout(HANG_GUARD, running.wait()).await.expect("the run is reported");
}

/// Without a Job (Windows) or a control socket (Linux, macOS).
#[tokio::test]
async fn a_degraded_run_says_that_it_was_one() {
    let start = |denied: bool| async move {
        let _denied = denied.then(crate::containment::denied::deny);
        let quick = spawn_async(node("0", &[]).contain_subtree()).await.unwrap();
        let mut spec = node("setInterval(()=>{},1000)", &[]).contain_subtree();
        spec.time_limit = Some(Duration::from_millis(300));
        (quick, spawn_async(spec).await.unwrap())
    };
    for denied in [true, false] {
        crate::logging::taken_for_test();
        let (quick, limited) = start(denied).await;
        for running in [quick, limited] {
            assert_eq!(running.is_degraded(), denied);
            assert_eq!(running.wait().await.degraded, denied);
            let again = running.control.tree.release();
            assert!(!(again.confirmed && denied), "{again:?}");
        }
        // For whoever has no terminal to say it in: checks, setup commands, installs. Counted at
        // the end: the quick one may be gone before the other has started.
        let said = |line: &serde_json::Value| line["message"] == crate::containment::LEADER_ONLY;
        let logged = crate::logging::taken_for_test().iter().filter(|line| said(line)).count();
        assert_eq!(logged, if denied { 2 } else { 0 });
    }
}

/// What the release of a tree says, by what held it.
#[test]
fn only_a_tree_that_was_held_is_confirmed() {
    let quick = || {
        let mut command = std::process::Command::new(node_path());
        command.args(["-e", "0"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command
    };
    let released = |denied: bool| {
        let _denied = denied.then(crate::containment::denied::deny);
        let (_child, tree) = start_contained(quick()).unwrap();
        tree.wait_exit();
        // The Job counts its last process a moment longer than the process itself runs.
        let start = Instant::now();
        while !tree.is_empty() && start.elapsed() < HANG_GUARD {
            std::thread::yield_now();
        }
        tree.release()
    };
    assert_eq!(released(true), crate::containment::ReleaseOutcome::leader_only());
    // Outside Windows a plain child has only its group, which whoever wants to can leave.
    let whole =
        if cfg!(windows) { crate::containment::ReleaseOutcome::confirmed() } else { crate::containment::ReleaseOutcome::leader_only() };
    assert_eq!(released(false), whole);
    #[cfg(windows)]
    {
        // Its Job still has somebody in it, whom the end of the tree ends.
        let mut command = std::process::Command::new(node_path());
        command.args(["-e", "setInterval(()=>{},1000)"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let (_child, tree) = start_contained(command).unwrap();
        assert_eq!(tree.release(), crate::containment::ReleaseOutcome::unconfirmed(None));
    }
}

/// AM13: When `release()` returns unconfirmed (including `leader_only`), `Finished.tree_confirmed_empty`
/// must be `false` even if `!degraded && waited_empty`.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am13_release_unconfirmed_sets_tree_confirmed_empty_false() {
    #[cfg(windows)]
    {
        // 1. Degraded / no-Job containment on Windows: release() is leader_only -> tree_confirmed_empty == false.
        let _denied = crate::containment::denied::deny();
        let degraded_done = run(node("0", &[])).await.unwrap();
        assert!(degraded_done.degraded, "denied containment must be degraded");
        assert!(!degraded_done.tree_confirmed_empty, "AM13: degraded no-Job run must have tree_confirmed_empty == false");
        drop(_denied);

        // 2. Non-degraded Job with waited_empty == true, but release() forced to leader_only (unconfirmed):
        // isolates the `released.confirmed` term in `!degraded && waited_empty && released.confirmed`.
        let dir = crate::util::test_dir("acc-am13-win");
        let _unconfirmed = test_force_release_unconfirmed::force_for(&dir);
        let done = run(node("0", &[]).cwd(&*dir)).await.unwrap();
        assert!(!done.degraded, "non-degraded Job run must have degraded == false");
        assert!(!done.tree_confirmed_empty, "AM13: release() returning leader_only (unconfirmed) must yield tree_confirmed_empty == false");
    }

    #[cfg(unix)]
    {
        // On Unix without pipe shim (`contain_subtree == false`, the exact path git uses),
        // containment is `Group` (`degraded == false`), `wait_empty` succeeds, and `release()`
        // returns `ReleaseOutcome::leader_only()` (`confirmed == false`).
        let done = run(node("0", &[])).await.unwrap();
        assert!(!done.degraded, "Unix group containment is not degraded");
        assert!(
            !done.tree_confirmed_empty,
            "AM13 (Unix): non-shim child returns leader_only on release and must NEVER report tree_confirmed_empty == true"
        );
    }
}
