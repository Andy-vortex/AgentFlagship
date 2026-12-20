//! The Linux shim in front of a process-layer CLI with plain pipes (M2), the drain report of `bye`
//! (M1) and the protocol version check.
//!
//! The shim and a stand-in kernel run as separate processes: this test binary re-executed with
//! `--exact role_entry`, where the `role_entry` test runs the role named in the environment.
//! Without a role variable `role_entry` does nothing.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::protocol::{KernelMessage, ShimMessage, read_message, write_message};
use contain::common::{SHIM_AUTH_LIMIT, ShimStdio, Token};
use contain::linux::control::{ControlServer, ControlSocket, Placement, ShimFinish, ShimLaunch};
use contain::posix::Pinned;

const ROLE_SHIM: &str = "CONTAIN_TEST_SHIM_ARGV";
const ROLE_KERNEL: &str = "CONTAIN_TEST_FAKE_KERNEL";
const LIMIT: Duration = Duration::from_secs(10);

/// Role entry: the shim (arguments as JSON in [`ROLE_SHIM`]) or a stand-in kernel that starts a
/// pipe-mode shim and then waits to be killed ([`ROLE_KERNEL`] names the output folder).
#[test]
fn role_entry() {
    if let Some(argv) = std::env::var_os(ROLE_SHIM) {
        let argv: Vec<String> = serde_json::from_str(argv.to_str().unwrap()).unwrap();
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        std::process::exit(contain::shim_unix::divert(&argv).expect("a shim command line"));
    }
    if let Some(out) = std::env::var_os(ROLE_KERNEL) {
        let out = PathBuf::from(out);
        let script = std::env::var("FAKE_KERNEL_SCRIPT").unwrap();
        let server = server();
        let (shim, launch) = start_pipe_shim(&server, &script, &out, true);
        let _pinned = Pinned::group_leader(shim.id()).unwrap();
        server.gate().bind_pid(&launch.key, shim.id());
        let _link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).expect("the shim authenticates");
        let _held = shim; // keeps the pipes; never waited on
        loop {
            thread::sleep(Duration::from_secs(60)); // until the test kills this process
        }
    }
}

fn server() -> ControlServer {
    ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-pipe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Starts this binary as a pipe-mode shim in front of `program args`, through
/// [`ControlServer::prepare_shim`] (stdout/stderr piped back; `group_leader` decides `process_group(0)`).
fn start_pipe_shim_program(
    server: &ControlServer,
    program: OsString,
    args: Vec<OsString>,
    out: &Path,
    group_leader: bool,
) -> (Child, ShimLaunch) {
    let token = Token::generate().unwrap();
    let launch = server.prepare_shim(ShimStdio::Pipes, token, program, args).unwrap();
    let argv: Vec<String> = launch.args.iter().map(|a| a.to_str().unwrap().to_string()).collect();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "role_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .env_remove(ROLE_KERNEL)
        .envs(launch.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .env("OUT", out)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if group_leader {
        cmd.process_group(0);
    }
    (cmd.spawn().unwrap(), launch)
}

/// Starts this binary as a pipe-mode shim in front of `sh -c script`, through
/// [`ControlServer::prepare_shim`] (stdout piped back; `group_leader` decides `process_group(0)`).
fn start_pipe_shim(server: &ControlServer, script: &str, out: &Path, group_leader: bool) -> (Child, ShimLaunch) {
    start_pipe_shim_program(server, "/bin/sh".into(), vec!["-c".into(), script.into()], out, group_leader)
}

fn wait_with_limit(child: &mut Child, limit: Duration) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "process {} did not exit within {limit:?}", child.id());
        thread::sleep(Duration::from_millis(20));
    }
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// `/proc/<pid>/stat` gone, or the process is a zombie.
fn dead(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat[stat.rfind(')').unwrap() + 1..].trim_start().starts_with('Z'),
        Err(_) => true,
    }
}

fn read_pid(file: &Path) -> u32 {
    assert!(until(Duration::from_secs(20), || fs::read_to_string(file).is_ok_and(|t| t.ends_with('\n'))), "{} written", file.display());
    fs::read_to_string(file).unwrap().trim().parse().unwrap()
}

#[test]
fn with_pipes_the_output_ends_when_the_cli_ends_and_bye_reports_a_drained_tree() {
    let out = scratch("eof");
    let server = server();
    let (mut shim, launch) = start_pipe_shim(&server, "echo from-the-cli; exit 4", &out, true);
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();

    // End of file on stdout arrives while the shim is still running (it waits for `exit`): the
    // shim no longer holds the pipe.
    let mut stdout = shim.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).unwrap();
        text
    });
    assert!(until(LIMIT, || reader.is_finished()), "stdout reached end of file before the shim was told to exit");
    assert!(reader.join().unwrap().contains("from-the-cli"));
    assert!(shim.try_wait().unwrap().is_none(), "the shim is still there");
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(4), None)));

    let end = link.finish(LIMIT).unwrap();
    assert_eq!(end, ShimFinish { code: 4, drained: true, remaining: 0, cli_exit: Some((Some(4), None)) });
    assert_eq!(pinned.reap().unwrap().code, Some(4));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn with_pipes_a_shim_that_does_not_lead_its_group_refuses_to_start_the_cli() {
    let out = scratch("nogroup");
    let server = server();
    let (mut shim, launch) = start_pipe_shim(&server, r#"touch "$OUT/started""#, &out, false);
    server.gate().bind_pid(&launch.key, shim.id());
    let status = wait_with_limit(&mut shim, LIMIT);
    let mut err = String::new();
    shim.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(status.code(), Some(125), "{err}");
    assert!(err.contains("process group"), "{err}");
    assert!(!out.join("started").exists());
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn with_pipes_spawn_failure_closes_stdio_and_reports_127() {
    let out = scratch("spawn-fail");
    let server = server();
    let missing = out.join("no-such-program");
    let (mut shim, launch) = start_pipe_shim_program(&server, missing.into_os_string(), Vec::new(), &out, true);
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();

    // Even when spawn fails, the shim releases its pipe ends so stdout and stderr reach EOF while
    // the shim is still waiting for `exit`.
    let mut stdout = shim.stdout.take().unwrap();
    let mut stderr = shim.stderr.take().unwrap();
    let out_reader = thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).unwrap();
        text
    });
    let err_reader = thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).unwrap();
        text
    });
    assert!(until(LIMIT, || out_reader.is_finished() && err_reader.is_finished()), "stdout and stderr reached EOF after spawn failure");
    // `start_pipe_shim_program` re-executes this test binary, so Rust's libtest harness prints its
    // own `running 1 test` header to stdout before `role_entry` runs (even with `--quiet`). Check
    // that nothing beyond those harness header lines was written before stdout reached EOF.
    let stdout_text = out_reader.join().unwrap();
    assert!(
        stdout_text.lines().all(|line| line.is_empty() || line == "running 1 test"),
        "unexpected stdout after spawn failure: {stdout_text:?}"
    );
    assert!(err_reader.join().unwrap().contains("cannot start"));
    assert!(shim.try_wait().unwrap().is_none(), "the shim is still there");
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(127), None)));

    let end = link.finish(LIMIT).unwrap();
    assert_eq!(end, ShimFinish { code: 127, drained: true, remaining: 0, cli_exit: Some((Some(127), None)) });
    assert_eq!(pinned.reap().unwrap().code, Some(127));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn when_the_kernel_is_killed_the_pipe_shim_ends_its_whole_tree() {
    struct TreeGuard {
        kernel: Option<Child>,
        identities: Vec<contain::common::Identity>,
        out: PathBuf,
    }
    impl Drop for TreeGuard {
        fn drop(&mut self) {
            if let Some(mut kernel) = self.kernel.take() {
                let _ = kernel.kill();
                let _ = kernel.wait();
            }
            if !self.identities.is_empty() {
                contain::posix::signal_all(&self.identities, contain::posix::Signal::Kill);
            }
            let _ = fs::remove_dir_all(&self.out);
        }
    }

    let out = scratch("kernel-death");
    // The CLI starts a setsid grandchild and both keep running.
    let script = r#"setsid sh -c 'echo $$ > "$OUT/gc.tmp"; mv "$OUT/gc.tmp" "$OUT/gc"; exec sleep 300' & echo $$ > "$OUT/cli.tmp"; mv "$OUT/cli.tmp" "$OUT/cli"; exec sleep 300"#;
    let kernel = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "role_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_KERNEL, &out)
        .env("FAKE_KERNEL_SCRIPT", script)
        .env("OUT", &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut guard = TreeGuard { kernel: Some(kernel), identities: Vec::new(), out: out.clone() };
    let (cli, gc) = (read_pid(&out.join("cli")), read_pid(&out.join("gc")));
    // The shim is the CLI's parent.
    let shim = {
        let stat = fs::read_to_string(format!("/proc/{cli}/stat")).unwrap();
        stat[stat.rfind(')').unwrap() + 1..].split_whitespace().nth(1).unwrap().parse::<u32>().unwrap()
    };
    for pid in [shim, cli, gc] {
        if let Ok(Some(id)) = contain::posix::identity_of(pid) {
            guard.identities.push(id);
        }
    }
    assert!(!dead(cli) && !dead(gc) && !dead(shim));

    let mut kernel = guard.kernel.take().unwrap();
    kernel.kill().unwrap(); // SIGKILL: no clean-up in the kernel
    kernel.wait().unwrap();
    assert!(until(LIMIT, || dead(shim) && dead(cli) && dead(gc)), "shim {shim}, CLI {cli} and setsid grandchild {gc} are gone");
}

/// Whether `sudo -n` works here (GitHub's runners allow it without a password).
fn sudo_works() -> bool {
    Command::new("sudo").args(["-n", "true"]).stdin(Stdio::null()).status().is_ok_and(|s| s.success())
}

#[test]
fn bye_says_not_drained_when_a_member_cannot_be_killed() {
    if !sudo_works() {
        eprintln!("SKIPPED: needs passwordless sudo to make a member the shim cannot kill");
        return;
    }
    let out = scratch("undrained");
    let server = server();
    // A root process in the subtree: the shim (this user) cannot signal it.
    // sudo resets the environment, so OUT is passed on explicitly.
    let script = r#"sudo -n env OUT="$OUT" sh -c 'echo $$ > "$OUT/root.tmp"; mv "$OUT/root.tmp" "$OUT/root"; exec sleep 300' & exit 0"#;
    let (mut shim, launch) = start_pipe_shim(&server, script, &out, true);
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();
    let root = read_pid(&out.join("root"));
    link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap();

    let end = link.finish(Duration::from_secs(20)).unwrap();
    assert!(!end.drained, "{end:?}");
    assert!(end.remaining >= 1, "{end:?}");
    assert_eq!(end.code, 0);
    pinned.reap().unwrap();
    let _ = Command::new("sudo").args(["-n", "kill", "-9", &root.to_string()]).status();
    assert!(until(LIMIT, || dead(root)));
    let _ = shim.wait();
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn a_hello_of_another_protocol_version_is_refused() {
    let server = server();
    let key = server.gate().issue().unwrap();
    server.gate().bind_pid(&key, std::process::id());
    let mut client = server.address().connect().unwrap();
    let old = format!("{{\"type\":\"hello\",\"key\":\"{}\",\"pid\":{}}}\n", key.to_hex(), std::process::id());
    std::io::Write::write_all(&mut client, old.as_bytes()).unwrap();
    client.set_read_timeout(Some(LIMIT)).unwrap();
    let answer: Option<KernelMessage> = read_message(&mut BufReader::new(&client)).unwrap();
    assert!(matches!(&answer, Some(KernelMessage::Refused { reason }) if reason.contains("protocol version 1")), "{answer:?}");
    // The key was not used up by the refusal.
    let mut again = server.address().connect().unwrap();
    write_message(
        &mut again,
        &ShimMessage::Hello { key: key.to_hex(), pid: std::process::id(), version: contain::common::protocol::PROTOCOL_VERSION },
    )
    .unwrap();
    again.set_read_timeout(Some(LIMIT)).unwrap();
    let go: Option<KernelMessage> = read_message(&mut BufReader::new(&again)).unwrap();
    assert_eq!(go, Some(KernelMessage::Go));
}
