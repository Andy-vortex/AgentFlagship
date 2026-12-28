//! The guard of a macOS terminal (PK2): it ends the CLI's tree once the kernel is dead, nobody else,
//! and nobody at all while the kernel lives or after it said `done`.
//!
//! The guard, the stand-in kernel and the stand-in CLI are this test binary again, each told its role
//! by a variable of its own. Every process here was started by the test or by one of those.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::{Identity, StartTime, TOKEN_ENV, Token};
use contain::macos::TreeGuard;
use contain::posix;

mod support;
use support::macos::untouched;
use support::unix::Ends;

const ROLE_GUARD: &str = "CONTAIN_GUARD_TEST_TOKEN";
const ROLE_KERNEL: &str = "CONTAIN_GUARD_TEST_KERNEL";
const ROLE_CLI: &str = "CONTAIN_GUARD_TEST_CLI";
const OUT: &str = "CONTAIN_GUARD_TEST_OUT";
/// Only against a test that hangs; not an assertion on how fast the product is.
const HANG_GUARD: Duration = Duration::from_secs(60);

fn role_args(name: &str) -> [&str; 5] {
    ["--exact", name, "--nocapture", "--test-threads=1", "--quiet"]
}

fn role(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(role_args(name));
    command
}

fn put(dir: &Path, name: &str, pid: u32) {
    let id = posix::identity_of(pid).unwrap().expect("the process runs");
    fs::write(dir.join("tmp").with_extension(name), format!("{} {}", id.pid, id.start.0)).unwrap();
    fs::rename(dir.join("tmp").with_extension(name), dir.join(name)).unwrap();
}

fn get(dir: &Path, name: &str) -> Ends {
    assert!(until(|| dir.join(name).exists()), "{name} runs");
    let text = fs::read_to_string(dir.join(name)).unwrap();
    let (pid, start) = text.split_once(' ').unwrap();
    Ends(Identity::new(pid.parse().unwrap(), StartTime(start.parse().unwrap())))
}

fn until(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= HANG_GUARD {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn gone(id: &Identity) -> bool {
    until(|| !posix::process_table().unwrap().entries.iter().any(|e| e.identity() == *id && !e.zombie))
}

/// One of the system's own programs, without a token.
fn sleeper() -> Child {
    Command::new("/bin/sleep").arg("300").env_remove(TOKEN_ENV).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap()
}

fn start_guard(token: &Token) -> TreeGuard {
    let program = std::env::current_exe().unwrap();
    let env = [(ROLE_GUARD.into(), token.to_hex().into())];
    let mut command = TreeGuard::command(program.as_os_str(), &role_args("role_guard_entry").map(OsString::from), &env);
    TreeGuard::ready(command.spawn().unwrap(), HANG_GUARD).unwrap()
}

fn start_cli(token: &Token, out: &Path) -> Child {
    let mut command = role("role_cli_entry");
    command.env(ROLE_CLI, "1").env_remove(ROLE_KERNEL).env(OUT, out).env(TOKEN_ENV, token.to_hex());
    command.process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap()
}

#[test]
fn role_guard_entry() {
    if let Ok(token) = std::env::var(ROLE_GUARD) {
        let argv: Vec<OsString> = TreeGuard::args(&Token::parse(&token).unwrap());
        std::process::exit(contain::shim_unix::divert(&argv).expect("a guard command line"));
    }
}

/// Ignores the hang-up and leaves a system program in a session of its own, without the token.
#[test]
fn role_cli_entry() {
    if std::env::var_os(ROLE_CLI).is_none() {
        return;
    }
    let out = PathBuf::from(std::env::var_os(OUT).unwrap());
    let mut far = Command::new("/bin/sleep");
    far.arg("300").env_remove(TOKEN_ENV).stdin(Stdio::null()).stdout(Stdio::null());
    // SAFETY: both calls are async-signal-safe and the closure touches nothing else.
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        far.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut far = far.spawn().unwrap();
    put(&out, "far", far.id());
    put(&out, "cli", std::process::id());
    let _ = far.wait();
}

/// Starts a guard, a CLI and, before and after it, a program that has nothing to do with it; then
/// waits to be killed.
#[test]
fn role_kernel_entry() {
    let Ok(mode) = std::env::var(ROLE_KERNEL) else { return };
    let out = PathBuf::from(std::env::var_os(OUT).unwrap());
    let token = Token::generate().unwrap();
    let guard = start_guard(&token);
    put(&out, "guard", guard.pid());
    let mut before = sleeper();
    let mut cli = start_cli(&token, &out);
    let mut after = sleeper();
    match mode.as_str() {
        "named" => guard.root(cli.id(), posix::start_time(cli.id()).unwrap()).unwrap(),
        // As if the CLI's pid had passed on to another program before the guard looked at it.
        "passed-on" => {
            let start = posix::start_time(before.id()).unwrap().unwrap();
            guard.root(before.id(), Some(StartTime(start.0 - 1))).unwrap();
        }
        other => panic!("unknown mode {other}"),
    }
    put(&out, "before", before.id());
    put(&out, "after", after.id());
    for child in [&mut before, &mut cli, &mut after] {
        let _ = child.wait();
    }
}

struct Scene {
    kernel: Child,
    out: PathBuf,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = self.kernel.kill();
        let _ = self.kernel.wait();
        let _ = fs::remove_dir_all(&self.out);
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-guard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn killed_kernel(mode: &str) {
    let out = scratch(mode);
    let kernel =
        role("role_kernel_entry").env(ROLE_KERNEL, mode).env(OUT, &out).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap();
    let mut scene = Scene { kernel, out };
    let [cli, far, before, after, guard] = ["cli", "far", "before", "after", "guard"].map(|name| get(&scene.out, name));
    assert!([&cli, &far, &before, &after].iter().all(|p| untouched(&p.0)), "nobody is signalled while the kernel lives");
    scene.kernel.kill().unwrap();
    scene.kernel.wait().unwrap();
    assert!(gone(&cli.0), "the CLI outlived the kernel");
    assert!(gone(&far.0), "what the CLI started outside its session outlived the kernel");
    assert!(gone(&guard.0), "the guard leaves when it is done");
    assert!(untouched(&before.0), "a program the kernel started before the CLI was signalled");
    assert!(untouched(&after.0), "a program the kernel started after the CLI was signalled");
}

#[test]
fn when_the_kernel_is_killed_the_guard_ends_the_clis_tree_and_nobody_else() {
    killed_kernel("named");
}

/// The token still finds the CLI; the program that has the pid now is left alone.
#[test]
fn a_root_whose_pid_has_passed_on_is_not_believed() {
    killed_kernel("passed-on");
}

#[test]
fn a_guard_that_was_told_done_signals_nobody() {
    let out = scratch("done");
    let token = Token::generate().unwrap();
    let guard = start_guard(&token);
    let guarding = Ends::of(guard.pid());
    let mut cli = start_cli(&token, &out);
    guard.root(cli.id(), posix::start_time(cli.id()).unwrap()).unwrap();
    let (named, far) = (get(&out, "cli"), get(&out, "far"));
    guard.done();
    assert!(gone(&guarding.0), "the guard leaves");
    assert!(untouched(&named.0) && untouched(&far.0), "the tree was signalled although the kernel had dealt with it");
    cli.kill().unwrap();
    cli.wait().unwrap();
    let _ = fs::remove_dir_all(&out);
}

#[test]
fn a_guard_that_does_not_get_ready_is_an_error_and_does_not_stay() {
    let child = TreeGuard::command("/bin/sleep".as_ref(), &["300".into()], &[]).spawn().unwrap();
    let id = Ends::of(child.id());
    assert!(TreeGuard::ready(child, Duration::from_millis(50)).is_err());
    assert!(gone(&id.0));
}
