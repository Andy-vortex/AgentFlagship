//! The macOS pipe-mode containment shim (MSH): kernel death EOF detection, `setsid` escapee
//! cleanup via `KERN_PROCARGS2` environment token, setup/spawn failure reporting, and file-socket
//! permissions, path-length limits and stale-socket cleanup.
//!
//! The shim, stand-in kernel and stand-in CLI run as separate processes: this test binary
//! re-executed with `--exact role_shim_entry`, `--exact role_kernel_entry`, or
//! `--exact role_cli_entry`, so each role is selected by test name and never collides with
//! inherited environment variables from a parent role. Without its role variable each entry test
//! does nothing.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::protocol::{KernelMessage, ShimMessage, read_message, write_message};
use contain::common::{SHIM_AUTH_LIMIT, SHIM_SETUP_FAILED, ShimStdio, Token};
use contain::posix::control::{
    Address, ControlServer, ControlSocket, Placement, ShimFinish, ShimLaunch, clean_stale_sockets, peer_credentials,
};
use contain::posix::{self, ExitInfo, Pinned, Signal};

mod support;
use support::macos::{system_environments_are_given, untouched};

const ROLE_SHIM: &str = "CONTAIN_MACOS_TEST_SHIM_ARGV";
const ROLE_KERNEL: &str = "CONTAIN_MACOS_TEST_FAKE_KERNEL";
const ROLE_CLI: &str = "CONTAIN_MACOS_TEST_FAKE_CLI";
const LIMIT: Duration = Duration::from_secs(10);

fn write_pid_atomic(dir: &Path, name: &str, pid: u32) {
    let tmp = dir.join(format!("{name}.tmp"));
    let final_path = dir.join(name);
    fs::write(&tmp, format!("{pid}\n")).unwrap();
    fs::rename(&tmp, &final_path).unwrap();
}

/// Role entry: the containment shim (`ROLE_SHIM`).
#[test]
fn role_shim_entry() {
    if let Some(argv) = std::env::var_os(ROLE_SHIM) {
        let argv: Vec<String> = serde_json::from_str(argv.to_str().unwrap()).unwrap();
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        std::process::exit(contain::shim_unix::divert(&argv).expect("a shim command line"));
    }
}

/// Role entry: a stand-in kernel (`ROLE_KERNEL`) that starts a pipe-mode shim and waits to be
/// killed.
#[test]
fn role_kernel_entry() {
    if let Some(out) = std::env::var_os(ROLE_KERNEL) {
        let out = PathBuf::from(out);
        let cli_mode = std::env::var("FAKE_CLI_MODE").unwrap_or_else(|_| "hang".into());
        // Bind the stand-in kernel's control socket inside `out` so when the test SIGKILLs this
        // process, `TreeGuard` removes the socket directory together with `out` (no `/tmp/af-*`
        // leak).
        let server = ControlServer::start(ControlSocket::bind_with(&Placement::TempDir(out.clone())).unwrap()).unwrap();
        let (mut shim, launch) = start_pipe_shim_cli(&server, &cli_mode, &out, true);
        // Forward shim/CLI stderr to this stand-in kernel's stderr so the parent test captures it
        // in failure diagnostics.
        if let Some(mut shim_err) = shim.stderr.take() {
            thread::spawn(move || {
                let mut stderr = io::stderr();
                let _ = io::copy(&mut shim_err, &mut stderr);
                let _ = stderr.flush();
            });
        }
        let _pinned = Pinned::group_leader(shim.id()).unwrap();
        server.gate().bind_pid(&launch.key, shim.id());
        let _link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).expect("the shim authenticates");
        let _held = shim; // keeps the pipes; never waited on
        loop {
            thread::sleep(Duration::from_secs(60)); // until the test kills this process
        }
    }
}

/// Role entry: a stand-in CLI (`ROLE_CLI`) that spawns a `setsid` grandchild.
#[test]
fn role_cli_entry() {
    if let Some(mode) = std::env::var_os(ROLE_CLI) {
        if mode == "idle" {
            thread::sleep(Duration::from_secs(300)); // ended by the test long before
            return;
        }
        let out = PathBuf::from(std::env::var_os("OUT").unwrap());
        write_pid_atomic(&out, "cli", std::process::id());
        if mode == "cleared" {
            write_pid_atomic(&out, "gc", idle_without_token().id());
            std::process::exit(0);
        }
        if mode == "double-held" {
            double_fork_after_go(&out);
            std::process::exit(0);
        }
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("300").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: `setsid` is async-signal-safe and the closure touches nothing else.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        let gc = cmd.spawn().unwrap();
        write_pid_atomic(&out, "gc", gc.id());
        // Intentionally leak `Child` handle without waiting so the grandchild stays alive.
        let _ = gc;
        if mode == "hang" {
            loop {
                thread::sleep(Duration::from_secs(60));
            }
        }
        std::process::exit(0);
    }
}

/// This test binary (no system program: its environment can always be read) doing nothing, in a
/// session of its own and without a containment token.
fn idle_without_token() -> Child {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "role_cli_entry", "--nocapture", "--test-threads=1", "--quiet"]);
    cmd.env(ROLE_CLI, "idle").env_remove(contain::common::TOKEN_ENV);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: `setsid` is async-signal-safe and the closure touches nothing else.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    cmd.spawn().unwrap()
}

/// Leaves a double-forked `/bin/sleep` behind, in a session of its own. The `/bin/sh` in between stays
/// until the file `go` appears.
fn double_fork_after_go(out: &Path) {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "/bin/sleep 300 </dev/null >/dev/null 2>&1 & echo $!; read _"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: `setsid` is async-signal-safe and the closure touches nothing else.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut between = cmd.spawn().unwrap();
    let mut line = String::new();
    io::BufRead::read_line(&mut BufReader::new(between.stdout.take().unwrap()), &mut line).unwrap();
    write_pid_atomic(out, "gc", line.trim().parse().unwrap());
    assert!(until(LIMIT, || out.join("go").exists()));
    drop(between.stdin.take());
    between.wait().unwrap();
}

/// Captures a child's stderr asynchronously so diagnostics can snapshot it at any time without
/// blocking even while the child (or a descendant holding the pipe) is still running.
struct StderrCapture {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl StderrCapture {
    fn start(stderr: Option<ChildStderr>) -> Self {
        let buf = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut reader) = stderr {
            let shared = Arc::clone(&buf);
            thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = reader.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut guard = shared.lock().unwrap_or_else(|p| p.into_inner());
                    guard.extend_from_slice(&chunk[..n]);
                }
            });
        }
        Self { buf }
    }

    fn snapshot(&self) -> String {
        let guard = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let text = String::from_utf8_lossy(&guard).into_owned();
        if text.is_empty() { "<empty>".to_string() } else { text }
    }
}

fn format_dir_listing(dir: &Path) -> String {
    let entries = match fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) => return format!("<read_dir({}) failed: {e}>", dir.display()),
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                let preview = if meta.len() <= 256 {
                    fs::read_to_string(&path).map(|s| format!(" content={s:?}")).unwrap_or_else(|e| format!(" read_err={e}"))
                } else {
                    String::new()
                };
                items.push(format!("{name} (file, {}B{preview})", meta.len()));
            }
            Ok(meta) if meta.is_dir() => items.push(format!("{name}/ (dir)")),
            Ok(meta) => items.push(format!("{name} (mode={:#o})", meta.permissions().mode())),
            Err(e) => items.push(format!("{name} (stat_err={e})")),
        }
    }
    items.sort();
    if items.is_empty() { format!("<empty dir {}>", dir.display()) } else { format!("{} => [{}]", dir.display(), items.join(", ")) }
}

fn format_proc_rows(watch_pids: &[u32]) -> String {
    let me = std::process::id();
    match posix::process_table() {
        Ok(table) => {
            let mut rows: Vec<String> = table
                .entries
                .iter()
                .filter(|e| watch_pids.contains(&e.pid) || watch_pids.contains(&e.ppid) || watch_pids.contains(&e.pgid) || e.ppid == me)
                .map(|e| {
                    format!(
                        "pid={} ppid={} pgid={} sid={:?} uid={} zombie={} start={}",
                        e.pid, e.ppid, e.pgid, e.sid, e.uid, e.zombie, e.start.0
                    )
                })
                .collect();
            rows.sort();
            format!("unreadable={} total={} relevant=[{}]", table.unreadable, table.entries.len(), rows.join("; "))
        }
        Err(e) => format!("<process_table failed: {e}>"),
    }
}

fn format_diag(dir: &Path, stderr: Option<&StderrCapture>, watch_pids: &[u32]) -> String {
    let err_text = stderr.map_or_else(|| "<not captured>".to_string(), StderrCapture::snapshot);
    format!("\n  dir: {}\n  procs: {}\n  stderr: {}", format_dir_listing(dir), format_proc_rows(watch_pids), err_text)
}

fn server() -> ControlServer {
    ControlServer::start(ControlSocket::bind().unwrap()).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from("/tmp").join(format!("contain-macos-pipe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn start_pipe_shim_program(
    server: &ControlServer,
    stdio: ShimStdio,
    program: OsString,
    args: Vec<OsString>,
    out: &Path,
    group_leader: bool,
    extra_env: &[(&str, &str)],
) -> (Child, ShimLaunch) {
    let token = Token::generate().unwrap();
    let launch = server.prepare_shim(stdio, token, program, args).unwrap();
    let argv: Vec<String> = launch.args.iter().map(|a| a.to_str().unwrap().to_string()).collect();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "role_shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .env_remove(ROLE_KERNEL)
        .env_remove(ROLE_CLI)
        .envs(launch.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .env("OUT", out)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    if group_leader {
        cmd.process_group(0);
    }
    (cmd.spawn().unwrap(), launch)
}

fn start_pipe_shim_sh(server: &ControlServer, script: &str, out: &Path, group_leader: bool) -> (Child, ShimLaunch) {
    start_pipe_shim_program(server, ShimStdio::Pipes, "/bin/sh".into(), vec!["-c".into(), script.into()], out, group_leader, &[])
}

fn start_pipe_shim_cli(server: &ControlServer, mode: &str, out: &Path, group_leader: bool) -> (Child, ShimLaunch) {
    let exe = std::env::current_exe().unwrap().into_os_string();
    let args = ["--exact", "role_cli_entry", "--nocapture", "--test-threads=1", "--quiet"].map(OsString::from).to_vec();
    start_pipe_shim_program(server, ShimStdio::Pipes, exe, args, out, group_leader, &[(ROLE_CLI, mode)])
}

fn wait_with_limit(child: &mut Child, limit: Duration, dir: &Path) -> ExitStatus {
    let pid = child.id();
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "process {pid} did not exit within {limit:?}{}", format_diag(dir, None, &[pid]));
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

fn dead(pid: u32) -> bool {
    match posix::process_table().unwrap().entries.iter().find(|e| e.pid == pid) {
        None => true,
        Some(e) => e.zombie,
    }
}

fn read_pid(file: &Path, stderr: &StderrCapture, watch_pids: &[u32]) -> u32 {
    assert!(
        until(Duration::from_secs(20), || fs::read_to_string(file).is_ok_and(|t| t.ends_with('\n'))),
        "{} written{}",
        file.display(),
        format_diag(file.parent().unwrap_or_else(|| Path::new("/tmp")), Some(stderr), watch_pids)
    );
    fs::read_to_string(file).unwrap().trim().parse().unwrap()
}

struct DirGuard(PathBuf);

impl DirGuard {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for DirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
            posix::signal_all(&self.identities, Signal::Kill);
        }
        let _ = fs::remove_dir_all(&self.out);
    }
}

#[test]
fn with_pipes_the_output_ends_when_the_cli_ends_and_bye_reports_a_drained_tree() {
    let out = DirGuard(scratch("eof"));
    let server = server();
    let (mut shim, launch) = start_pipe_shim_sh(&server, "echo from-the-cli; exit 4", out.path(), true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();

    let mut stdout = shim.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).unwrap();
        text
    });
    assert!(
        until(LIMIT, || reader.is_finished()),
        "stdout reached end of file before the shim was told to exit{}",
        format_diag(out.path(), Some(&shim_err), &[shim_pid])
    );
    assert!(reader.join().unwrap().contains("from-the-cli"));
    assert!(shim.try_wait().unwrap().is_none(), "the shim is still there");
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(4), None)));

    let end = link.finish(LIMIT).unwrap();
    assert_eq!(end, ShimFinish { code: 4, drained: true, remaining: 0, cli_exit: Some((Some(4), None)) });
    assert_eq!(pinned.reap().unwrap().code, Some(4));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

#[test]
fn setsid_grandchild_is_killed_by_token_after_cli_exits() {
    let out = scratch("setsid-token");
    let mut guard = TreeGuard { kernel: None, identities: Vec::new(), out: out.clone() };
    let server = server();
    let (mut shim, launch) = start_pipe_shim_cli(&server, "exit", &out, true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();

    let gc = read_pid(&out.join("gc"), &shim_err, &[shim_pid]);
    if let Ok(Some(id)) = posix::identity_of(gc) {
        guard.identities.push(id);
    }
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    assert!(!dead(gc), "setsid grandchild {gc} is still running after CLI exited{}", format_diag(&out, Some(&shim_err), &[shim_pid, gc]));

    let end = link.finish(LIMIT).unwrap();
    assert_eq!(
        end,
        ShimFinish { code: 0, drained: true, remaining: 0, cli_exit: Some((Some(0), None)) },
        "unexpected ShimFinish{}",
        format_diag(&out, Some(&shim_err), &[shim_pid, gc])
    );
    assert!(until(LIMIT, || dead(gc)), "setsid grandchild {gc} was killed by token{}", format_diag(&out, Some(&shim_err), &[shim_pid, gc]));
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

/// CT1: a double-forked system program is ended when the process in between was there long enough to
/// be seen (for the other case see `tests/macos_shim_double_fork.rs`).
#[test]
fn a_double_forked_system_program_is_ended_when_its_parent_was_seen() {
    system_environments_are_given();
    let out = scratch("double-held");
    let mut guard = TreeGuard { kernel: None, identities: Vec::new(), out: out.clone() };
    let server = server();
    let (mut shim, launch) = start_pipe_shim_cli(&server, "double-held", &out, true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();

    let gc = read_pid(&out.join("gc"), &shim_err, &[shim_pid]);
    guard.identities.push(posix::identity_of(gc).unwrap().expect("the double-forked sleep runs"));
    let listed = link.request(&KernelMessage::List, LIMIT).unwrap();
    assert!(matches!(&listed, ShimMessage::Members { members, .. } if members.iter().any(|m| m.pid == gc)), "{listed:?}");
    fs::write(out.join("go"), b"").unwrap();
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    assert!(!dead(gc), "the sleep outlives the CLI");

    let end = link.finish(LIMIT).unwrap();
    let diag = format_diag(&out, Some(&shim_err), &[shim_pid, gc]);
    assert_eq!(end, ShimFinish { code: 0, drained: true, remaining: 0, cli_exit: Some((Some(0), None)) }, "{diag}");
    assert!(dead(gc), "{diag}");
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

/// CT1: what the user starts while the CLI runs. It has the same user, a later start and an
/// environment nobody can read, and it is not a descendant: it is not signalled, and it does not
/// keep the shim from reporting an empty tree.
#[test]
fn a_system_program_the_user_starts_meanwhile_is_left_alone_and_not_in_the_way() {
    system_environments_are_given();
    let out = scratch("user-program");
    let mut guard = TreeGuard { kernel: None, identities: Vec::new(), out: out.clone() };
    let server = server();
    let (mut shim, launch) = start_pipe_shim_cli(&server, "exit", &out, true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();
    let gc = read_pid(&out.join("gc"), &shim_err, &[shim_pid]);
    if let Ok(Some(id)) = posix::identity_of(gc) {
        guard.identities.push(id);
    }

    let mut users = Command::new("/bin/sleep").arg("300").stdin(Stdio::null()).process_group(0).spawn().unwrap();
    let users_id = posix::identity_of(users.id()).unwrap().unwrap();
    guard.identities.push(users_id);
    assert!(users_id.start > posix::start_time(shim_pid).unwrap().unwrap());

    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    let end = link.finish(LIMIT).unwrap();
    let diag = format_diag(&out, Some(&shim_err), &[shim_pid, gc, users.id()]);
    let left_alone = untouched(&users_id);
    users.kill().unwrap();
    users.wait().unwrap();
    assert!(left_alone, "the user's own program was signalled{diag}");
    assert_eq!(end, ShimFinish { code: 0, drained: true, remaining: 0, cli_exit: Some((Some(0), None)) }, "{diag}");
    assert!(dead(gc), "while the CLI's own is ended{diag}");
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

/// CT1-R: two copies of the same program with a readable environment and no token. The one the CLI
/// started is ended by its descent; the user's is not signalled and not in the way.
#[test]
fn a_descendant_that_dropped_the_token_is_ended_and_the_users_program_is_not() {
    let out = scratch("cleared-token");
    let mut guard = TreeGuard { kernel: None, identities: Vec::new(), out: out.clone() };
    let server = server();
    let (mut shim, launch) = start_pipe_shim_cli(&server, "cleared", &out, true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();
    let gc = read_pid(&out.join("gc"), &shim_err, &[shim_pid]);
    guard.identities.push(posix::identity_of(gc).unwrap().expect("the descendant runs"));
    let mut users = idle_without_token();
    let users_id = posix::identity_of(users.id()).unwrap().unwrap();
    guard.identities.push(users_id);
    for pid in [gc, users.id()] {
        assert_eq!(posix::read_token(pid).unwrap(), None, "read, and there is no token");
    }
    assert!(users_id.start > posix::start_time(shim_pid).unwrap().unwrap());

    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    let end = link.finish(LIMIT).unwrap();
    let diag = format_diag(&out, Some(&shim_err), &[shim_pid, gc, users.id()]);
    let left_alone = untouched(&users_id);
    users.kill().unwrap();
    users.wait().unwrap();
    assert!(left_alone, "the user's own program was signalled{diag}");
    assert_eq!(end, ShimFinish { code: 0, drained: true, remaining: 0, cli_exit: Some((Some(0), None)) }, "{diag}");
    assert!(dead(gc), "the descendant is ended{diag}");
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

#[test]
fn when_the_kernel_is_killed_the_pipe_shim_ends_its_whole_tree() {
    let out = scratch("kernel-death");
    let mut kernel = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "role_kernel_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_KERNEL, &out)
        .env_remove(ROLE_SHIM)
        .env_remove(ROLE_CLI)
        .env("FAKE_CLI_MODE", "hang")
        .env("OUT", &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let kernel_pid = kernel.id();
    let kernel_err = StderrCapture::start(kernel.stderr.take());
    let mut guard = TreeGuard { kernel: Some(kernel), identities: Vec::new(), out: out.clone() };
    let cli = read_pid(&out.join("cli"), &kernel_err, &[kernel_pid]);
    let gc = read_pid(&out.join("gc"), &kernel_err, &[kernel_pid, cli]);
    let shim = posix::process_table()
        .unwrap()
        .entries
        .iter()
        .find(|e| e.pid == cli)
        .unwrap_or_else(|| panic!("CLI row {cli} in process table{}", format_diag(&out, Some(&kernel_err), &[kernel_pid, cli, gc])))
        .ppid;
    for pid in [shim, cli, gc] {
        if let Ok(Some(id)) = posix::identity_of(pid) {
            guard.identities.push(id);
        }
    }
    assert!(
        !dead(cli) && !dead(gc) && !dead(shim),
        "expected shim {shim}, CLI {cli} and gc {gc} alive before kernel SIGKILL{}",
        format_diag(&out, Some(&kernel_err), &[kernel_pid, shim, cli, gc])
    );

    let mut kernel = guard.kernel.take().unwrap();
    kernel.kill().unwrap(); // SIGKILL: no clean-up in the kernel
    kernel.wait().unwrap();
    assert!(
        until(LIMIT, || dead(shim) && dead(cli) && dead(gc)),
        "shim {shim}, CLI {cli} and setsid grandchild {gc} are gone{}",
        format_diag(&out, Some(&kernel_err), &[kernel_pid, shim, cli, gc])
    );
}

#[test]
fn shim_setup_failures_report_errors_and_never_start_the_cli() {
    let out_guard = DirGuard(scratch("setup-fail"));
    let out = out_guard.path();
    let server = server();

    // 1. Not a process group leader.
    let (mut shim, launch) = start_pipe_shim_sh(&server, r#"touch "$OUT/nogroup""#, out, false);
    server.gate().bind_pid(&launch.key, shim.id());
    let status = wait_with_limit(&mut shim, LIMIT, out);
    let mut err = String::new();
    shim.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(status.code(), Some(SHIM_SETUP_FAILED), "{err}");
    assert!(err.contains("process group"), "{err}");
    assert!(!out.join("nogroup").exists());
    server.gate().revoke(&launch.key);

    // 2. Terminal mode is refused on macOS.
    let (mut shim, launch) = start_pipe_shim_program(
        &server,
        ShimStdio::Terminal,
        "/bin/sh".into(),
        vec!["-c".into(), r#"touch "$OUT/pty""#.into()],
        out,
        true,
        &[],
    );
    server.gate().bind_pid(&launch.key, shim.id());
    let status = wait_with_limit(&mut shim, LIMIT, out);
    let mut err = String::new();
    shim.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(status.code(), Some(SHIM_SETUP_FAILED), "{err}");
    assert!(err.contains("pipe-mode"), "{err}");
    assert!(!out.join("pty").exists());
    server.gate().revoke(&launch.key);

    // 3. Missing kernel address refuses to start the CLI immediately.
    let token = Token::generate().unwrap();
    let line = contain::common::ShimLine {
        stdio: ShimStdio::Pipes,
        token,
        program: "/bin/sh".into(),
        args: vec!["-c".into(), r#"touch "$OUT/noaddr""#.into()],
    };
    let argv: Vec<String> = line.to_args().iter().map(|a| a.to_str().unwrap().to_string()).collect();
    let mut no_addr_cmd = Command::new(std::env::current_exe().unwrap());
    no_addr_cmd
        .args(["--exact", "role_shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .env_remove(ROLE_KERNEL)
        .env_remove(ROLE_CLI)
        .env_remove(contain::common::SHIM_ADDR_ENV)
        .env_remove(contain::common::SHIM_KEY_ENV)
        .env("OUT", out)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut no_addr_shim = no_addr_cmd.spawn().unwrap();
    let status = wait_with_limit(&mut no_addr_shim, LIMIT, out);
    let mut err = String::new();
    no_addr_shim.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(status.code(), Some(SHIM_SETUP_FAILED), "{err}");
    assert!(err.contains("no kernel address"), "{err}");
    assert!(!out.join("noaddr").exists());

    // 4. Missing CLI program closes stdio and reports 127.
    let missing = out.join("no-such-program");
    let (mut shim, launch) = start_pipe_shim_program(&server, ShimStdio::Pipes, missing.into_os_string(), Vec::new(), out, true, &[]);
    let shim_pid = shim.id();
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();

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
    assert!(
        until(LIMIT, || out_reader.is_finished() && err_reader.is_finished()),
        "stdout (finished={}) and stderr (finished={}) reached EOF after spawn failure{}",
        out_reader.is_finished(),
        err_reader.is_finished(),
        format_diag(out, None, &[shim_pid])
    );
    let stdout_text = out_reader.join().unwrap();
    assert!(
        stdout_text.lines().all(|line| line.is_empty() || line == "running 1 test"),
        "unexpected stdout after spawn failure: {stdout_text:?}"
    );
    assert!(err_reader.join().unwrap().contains("cannot start"));
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(127), None)));

    let end = link.finish(LIMIT).unwrap();
    assert_eq!(end, ShimFinish { code: 127, drained: true, remaining: 0, cli_exit: Some((Some(127), None)) });
    assert_eq!(pinned.reap().unwrap().code, Some(127));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}

#[test]
fn file_socket_permissions_path_limit_drop_cleanup_and_stale_socket_cleanup() {
    let base_guard = DirGuard(scratch("sock"));
    let base = base_guard.path();

    // Abstract namespace is unsupported on macOS.
    assert_eq!(ControlSocket::bind_with(&Placement::Abstract).unwrap_err().kind(), io::ErrorKind::Unsupported);

    // TempDir placement creates 0700 folder and 0600 socket, authenticates peer credentials, and
    // removes both on Drop.
    let (socket_path, dir_path) = {
        let sock = ControlSocket::bind_with(&Placement::TempDir(base.to_path_buf())).unwrap();
        let (socket_path, dir_path) = match sock.address() {
            Address::Path { socket, dir: Some(dir) } => (socket.clone(), dir.clone()),
            other => panic!("expected Path with dir, got {other:?}"),
        };
        assert_eq!(fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&socket_path).unwrap().permissions().mode() & 0o777, 0o600);

        let client = sock.address().connect().unwrap();
        let (server_side, _) = sock.listener().accept().unwrap();
        let peer = peer_credentials(&server_side).unwrap();
        assert_eq!(peer.pid, std::process::id());
        assert_eq!(peer.uid, posix::own_uid());
        drop(client);
        (socket_path, dir_path)
    };
    assert!(!socket_path.exists(), "socket file removed on drop");
    assert!(!dir_path.exists(), "temp folder removed on drop");

    // RuntimeDir rejects wrong permissions (0755) and paths over 100 bytes.
    let bad_perm = base.join("perm755");
    fs::create_dir(&bad_perm).unwrap();
    fs::set_permissions(&bad_perm, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ControlSocket::bind_with(&Placement::RuntimeDir(bad_perm)).unwrap_err().kind(), io::ErrorKind::PermissionDenied);

    let too_long = base.join("a".repeat(85));
    fs::create_dir(&too_long).unwrap();
    fs::set_permissions(&too_long, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(ControlSocket::bind_with(&Placement::RuntimeDir(too_long)).unwrap_err().kind(), io::ErrorKind::InvalidInput);

    // Stale socket cleanup removes dead-pid entries and keeps live-pid ones.
    let runtime_dir = base.join("rt");
    fs::create_dir(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let dead_pid = 999_999u32;
    let live_pid = std::process::id();
    let stale_rt = runtime_dir.join(format!("af-{dead_pid}-deadbeef.sock"));
    let live_rt = runtime_dir.join(format!("af-{live_pid}-deadbeef.sock"));
    fs::write(&stale_rt, b"").unwrap();
    fs::write(&live_rt, b"").unwrap();

    let temp_base = base.join("tmp");
    fs::create_dir(&temp_base).unwrap();
    let stale_dir = temp_base.join("af-stale1");
    let live_dir = temp_base.join("af-live01");
    fs::create_dir(&stale_dir).unwrap();
    fs::create_dir(&live_dir).unwrap();
    fs::write(stale_dir.join(format!("k-{dead_pid}.sock")), b"").unwrap();
    fs::write(live_dir.join(format!("k-{live_pid}.sock")), b"").unwrap();

    let removed = clean_stale_sockets(Some(&runtime_dir), &temp_base);
    assert_eq!(removed, 2);
    assert!(!stale_rt.exists());
    assert!(live_rt.exists());
    assert!(!stale_dir.exists());
    assert!(live_dir.exists());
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

/// On macOS, a zombie process's `KERN_PROCARGS2` is routinely unreadable, yet it runs no code and
/// holds no directory. Verify on the real Darwin process table that a same-user zombie started
/// after the shim (and outside the shim's subtree/group/session) does not make the scan incomplete
/// or block `Bye { drained: true }`.
///
/// Note: deterministically creating a long-lived same-euid non-zombie process whose
/// `KERN_PROCARGS2` fails is not feasible for an unprivileged macOS test (setuid binaries run with
/// euid 0, and `execve` `EINVAL` windows last microseconds); that branch is covered by the
/// platform-neutral unit tests in `contain::common::scan::tests`.
#[test]
fn same_user_zombie_does_not_block_drained_confirmation() {
    struct ReapGuard {
        pinned: Option<Pinned>,
        child: Option<Child>,
    }
    impl Drop for ReapGuard {
        fn drop(&mut self) {
            if let Some(pinned) = self.pinned.take() {
                let _ = pinned.signal(Signal::Kill);
                let _ = pinned.reap();
                // Already reaped through `Pinned`; drop `Child` without calling `wait`.
                let _ = self.child.take();
            } else if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    let out = DirGuard(scratch("zombie"));
    let server = server();
    let (mut shim, launch) = start_pipe_shim_sh(&server, "exit 0", out.path(), true);
    let shim_pid = shim.id();
    let shim_err = StderrCapture::start(shim.stderr.take());
    let pinned = Pinned::group_leader(shim_pid).unwrap();
    server.gate().bind_pid(&launch.key, shim_pid);
    let mut link = server.wait_for(shim_pid, SHIM_AUTH_LIMIT).unwrap();

    // Spawn an unrelated same-user process AFTER the shim started and leave it unreaped so it
    // stays in the kernel as a zombie with `start >= not_before`. On macOS `proc_listallpids`
    // only enumerates active processes (`PROC_ALLPROCLIST`), so zombies disappear from
    // `process_table()` (or, if caught mid-transition, carry `pbi_status == SZOMB`). Use
    // `Pinned::wait_exit` (`waitid(P_PID, ..., WEXITED | WNOWAIT)`) to confirm the child has
    // exited without reaping it.
    let zombie = Command::new("/usr/bin/true").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let zombie_pid = zombie.id();
    let zombie_pinned = Pinned::new(zombie_pid).unwrap();
    let reap_zombie = ReapGuard { pinned: Some(zombie_pinned), child: Some(zombie) };
    let zombie_exit = reap_zombie.pinned.as_ref().unwrap().wait_exit().unwrap();
    assert_eq!(
        zombie_exit,
        ExitInfo::exited(0),
        "child {zombie_pid} should exit cleanly before becoming a zombie{}",
        format_diag(out.path(), Some(&shim_err), &[shim_pid, zombie_pid])
    );
    let kill_zero = nix::sys::signal::kill(nix::unistd::Pid::from_raw(zombie_pid as i32), None);
    assert!(
        kill_zero.is_ok(),
        "unreaped zombie {zombie_pid} should still exist in kernel (kill 0 -> {kill_zero:?}){}",
        format_diag(out.path(), Some(&shim_err), &[shim_pid, zombie_pid])
    );
    let token_probe = posix::read_token(zombie_pid);
    let table = posix::process_table().unwrap();
    if let Some(row) = table.entries.iter().find(|e| e.pid == zombie_pid) {
        assert!(
            row.zombie,
            "if listed in process_table, unreaped child {zombie_pid} must be marked zombie (row={row:?}, token_probe={token_probe:?}){}",
            format_diag(out.path(), Some(&shim_err), &[shim_pid, zombie_pid])
        );
    }

    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    let end = link.finish(LIMIT).unwrap();
    assert_eq!(
        end,
        ShimFinish { code: 0, drained: true, remaining: 0, cli_exit: Some((Some(0), None)) },
        "same-user unreaped zombie {zombie_pid} (token_probe={token_probe:?}) must not block drained confirmation{}",
        format_diag(out.path(), Some(&shim_err), &[shim_pid, zombie_pid])
    );
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}
