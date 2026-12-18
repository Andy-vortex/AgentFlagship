//! Tests of the child process layer with real programs. Helper programs are small scripts run
//! with `node` (on PATH wherever the suite runs). The stop cases are ported from
//! packages/kernel/test/pty-exit.test.ts and worker-timeout.test.ts.

use super::*;
use std::path::Path;
#[cfg(unix)]
use std::time::Instant;

fn node(script: &str, args: &[&str]) -> Spec {
    let mut all = vec!["-e".to_string(), script.to_string()];
    all.extend(args.iter().map(|a| a.to_string()));
    Spec::new("node", all)
}

fn registry() -> Arc<Registry> {
    Arc::new(Registry::default())
}

/// A process that has ended but was not reaped yet (a zombie) is not alive.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    if kill(Pid::from_raw(pid as i32), None).is_err() {
        return false;
    }
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.split(") ").nth(1).is_some_and(|rest| rest.starts_with('Z')),
        Err(_) => !cfg!(target_os = "linux"),
    }
}

/// The group kill reaches a grandchild a moment after its parent's exit is reported; poll.
#[cfg(unix)]
async fn gone(pid: u32) -> bool {
    for _ in 0..80 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    !alive(pid)
}

/// The grandchild installs its handlers before it writes its ready file.
const GRANDCHILD: &str =
    "process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});require('fs').writeFileSync(process.argv[1],'');setInterval(()=>{},1000)";

/// Ignores SIGTERM and starts a grandchild that ignores it too; writes both pids.
fn stubborn() -> String {
    format!(
        "const G={g:?};const fs=require('fs'),{{spawn}}=require('child_process');process.on('SIGTERM',()=>{{}});process.on('SIGHUP',()=>{{}});\
         const g=spawn(process.execPath,['-e',G,process.argv[1]+'.ready'],{{stdio:'ignore'}});\
         fs.writeFileSync(process.argv[1],JSON.stringify({{child:process.pid,grandchild:g.pid}}));setInterval(()=>{{}},1000)",
        g = GRANDCHILD
    )
}

/// Exits on SIGTERM at once but leaves a grandchild that ignores it.
fn leaves_grandchild() -> String {
    format!(
        "const G={g:?};const fs=require('fs'),{{spawn}}=require('child_process');\
         const g=spawn(process.execPath,['-e',G,process.argv[1]+'.ready'],{{stdio:'ignore'}});\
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

/// Kills whatever a test left behind, pass or fail.
#[cfg(unix)]
struct Cleanup(Vec<u32>);

#[cfg(unix)]
impl Drop for Cleanup {
    fn drop(&mut self) {
        for pid in &self.0 {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(*pid as i32), nix::sys::signal::Signal::SIGKILL);
        }
    }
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
    let _cleanup = Cleanup(vec![child, grandchild]);
    let requested = Instant::now();
    let stopping = {
        let running = running.clone();
        tokio::spawn(async move { running.stop().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(registry.count(), 1, "not released while the child still runs");
    assert!(alive(child));
    let finished = stopping.await.unwrap();
    assert!(requested.elapsed() >= Duration::from_millis(250), "the grace period comes first");
    assert!(finished.stopped);
    assert_eq!(finished.signal, Some(9));
    assert_eq!(registry.count(), 0);
    assert!(!alive(child));
    assert!(gone(grandchild).await, "the grandchild is ended too");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[tokio::test]
async fn a_child_that_obeys_sigterm_leaves_no_grandchild() {
    let dir = crate::util::test_dir("leaves");
    let file = dir.join("pids.json");
    let running = spawn_in(node(&leaves_grandchild(), &[&file.to_string_lossy()]).grace(Duration::from_millis(300)), &registry()).unwrap();
    let (child, grandchild) = wait_for_pids(&file).await;
    let _cleanup = Cleanup(vec![child, grandchild]);
    let finished = running.stop().await;
    assert_eq!(finished.code, Some(0));
    assert!(!alive(child));
    assert!(gone(grandchild).await, "the grandchild is ended too");
    let _ = std::fs::remove_dir_all(dir);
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
    let _cleanup = Cleanup(vec![child, grandchild]);
    let finished = running.wait().await;
    assert!(finished.timed_out);
    assert!(!finished.stopped, "a time limit is not a user stop");
    assert!(started.elapsed() >= Duration::from_millis(1500));
    assert!(!alive(child));
    assert!(gone(grandchild).await);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_time_limit_applies_on_every_system() {
    let finished =
        spawn_in(node("setInterval(()=>{},1000)", &[]).time_limit(Duration::from_millis(300)), &registry()).unwrap().wait().await;
    assert!(finished.timed_out);
    assert!(!finished.success());
}

#[tokio::test]
async fn writing_to_a_child_that_closed_its_input_is_harmless() {
    let running =
        spawn_in(node("process.stdin.destroy();process.stdout.write('ready');setTimeout(()=>{},1500)", &[]).with_stdin(), &registry())
            .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mut refused = 0;
    for _ in 0..50 {
        if !running.write(&[b'x'; 65536]).await {
            refused += 1;
        }
    }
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
/// sees no kernel variables and does see the user's and the patch.
#[tokio::test]
async fn the_child_environment_has_no_kernel_variables() {
    let mut base: Vec<(String, String)> =
        std::env::vars().filter(|(k, _)| ["PATH", "SYSTEMROOT", "PATHEXT"].contains(&k.to_ascii_uppercase().as_str())).collect();
    base.extend([("PORT".into(), "45678".into()), ("ELECTRON_RUN_AS_NODE".into(), "1".into()), ("AF_ENV_PROBE".into(), "kept".into())]);
    // Env::Exact skips the filter, so build what Env::Worker would give from this base.
    let filtered = env::worker_env(
        base.into_iter().map(|(k, v)| (k.into(), v.into())),
        &vec![("AGENT_OFFICE_ROLE".into(), Some("worker".into()))],
        cfg!(windows),
    );
    let exact = filtered.into_iter().map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap())).collect();
    let finished = run_in(node("process.stdout.write(JSON.stringify(process.env))", &[]).env(Env::Exact(exact)), &registry()).await;
    let seen: serde_json::Value = serde_json::from_str(&finished.stdout).unwrap();
    assert_eq!(seen.get("PORT"), None);
    assert_eq!(seen.get("ELECTRON_RUN_AS_NODE"), None);
    assert_eq!(seen["AF_ENV_PROBE"], "kept");
    assert_eq!(seen["AGENT_OFFICE_ROLE"], "worker");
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

async fn run_in(spec: Spec, registry: &Arc<Registry>) -> Arc<Finished> {
    spawn_in(spec, registry).unwrap().wait().await
}
