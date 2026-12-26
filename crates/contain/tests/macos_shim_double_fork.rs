//! CT1: a double-forked system program whose parent exits right after the fork, under the real shim.
//!
//! In a test binary of its own, and with one test only: while an orphan runs that nobody can
//! attribute, no other shim of this user in the same coalition can report an empty tree either
//! (`docs/kernel-contract/open-questions.md` 30), so it must not run next to tests that expect one.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use contain::common::{Identity, SHIM_AUTH_LIMIT, ShimStdio, Token};
use contain::posix::control::{ControlServer, ControlSocket};
use contain::posix::{self, Pinned, Signal};

mod support;
use support::macos::{system_environments_are_given, untouched};

const ROLE_SHIM: &str = "CONTAIN_MACOS_TEST_SHIM_ARGV";
const ROLE_CLI: &str = "CONTAIN_MACOS_TEST_FAKE_CLI";
const LIMIT: Duration = Duration::from_secs(10);

/// Role entry: the containment shim.
#[test]
fn role_shim_entry() {
    if let Some(argv) = std::env::var_os(ROLE_SHIM) {
        let argv: Vec<String> = serde_json::from_str(argv.to_str().unwrap()).unwrap();
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        std::process::exit(contain::shim_unix::divert(&argv).expect("a shim command line"));
    }
}

/// Role entry: the stand-in CLI.
#[test]
fn role_cli_entry() {
    if let Some(out) = std::env::var_os(ROLE_CLI) {
        double_fork(&PathBuf::from(out));
        std::process::exit(0);
    }
}

/// Leaves a `/bin/sleep` behind whose parent exits right after forking it: `setsid`, `fork`, and
/// the process in between is gone before the sleep has even started.
fn double_fork(out: &Path) {
    use std::os::fd::AsRawFd;
    let (mut read, write) = std::os::unix::net::UnixStream::pair().unwrap();
    let fd = write.as_raw_fd();
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("300").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: only async-signal-safe calls (setsid, fork, _exit, getpid, write) on plain values; this
    // role process runs nothing else that the forked copies could find half done.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            match libc::fork() {
                -1 => Err(io::Error::last_os_error()),
                0 => {
                    let pid = libc::getpid().to_ne_bytes();
                    libc::write(fd, pid.as_ptr().cast(), pid.len());
                    Ok(())
                }
                _ => libc::_exit(0),
            }
        });
    }
    let mut between = cmd.spawn().unwrap();
    assert!(between.wait().unwrap().success());
    let mut pid = [0u8; 4];
    read.read_exact(&mut pid).unwrap();
    fs::write(out.join("gc.tmp"), u32::from_ne_bytes(pid).to_string()).unwrap();
    fs::rename(out.join("gc.tmp"), out.join("gc")).unwrap();
}

/// Ends what the test may leave, by pid and start time, and removes its folder.
struct Cleanup(PathBuf, Vec<Identity>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        posix::signal_all(&self.1, Signal::Kill);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether the shim saw the process in between is a matter of microseconds, so both ends are
/// allowed, but nothing in the middle: either the sleep is ended and the tree is reported empty, or
/// it is left entirely alone and the tree is reported **not** empty. Where the environment can be
/// read the token decides and it is always ended.
#[test]
fn a_double_forked_system_program_is_ended_or_reported_but_never_missed() {
    let given = system_environments_are_given();
    let out = PathBuf::from("/tmp").join(format!("contain-macos-double-fork-{}", std::process::id()));
    fs::create_dir_all(&out).unwrap();
    let mut cleanup = Cleanup(out.clone(), Vec::new());
    let server = ControlServer::start(ControlSocket::bind().unwrap()).unwrap();
    let exe = std::env::current_exe().unwrap();
    let args = ["--exact", "role_cli_entry", "--nocapture", "--test-threads=1", "--quiet"].map(OsString::from).to_vec();
    let launch = server.prepare_shim(ShimStdio::Pipes, Token::generate().unwrap(), exe.clone().into_os_string(), args).unwrap();
    let argv: Vec<&str> = launch.args.iter().map(|a| a.to_str().unwrap()).collect();
    let mut shim = Command::new(exe)
        .args(["--exact", "role_shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .envs(launch.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .env(ROLE_CLI, &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    let gc: u32 = fs::read_to_string(out.join("gc")).unwrap().parse().unwrap();
    let id = posix::identity_of(gc).unwrap().expect("the double-forked sleep runs");
    cleanup.1.push(id);

    let end = link.finish(LIMIT).unwrap();
    eprintln!("CT1 double fork: {end:?}");
    if end.drained {
        assert_ne!(posix::identity_of(gc).unwrap(), Some(id), "reported empty while the sleep runs");
    } else {
        assert!(!given, "the token was readable");
        assert!(end.remaining >= 1, "{end:?}");
        assert!(untouched(&id), "a process nobody can attribute was signalled");
    }
    assert_eq!(pinned.reap().unwrap().code, Some(0));
    server.gate().revoke(&launch.key);
    let _ = shim.wait();
}
