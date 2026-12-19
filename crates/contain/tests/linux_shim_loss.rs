//! A member kills its own shim (H3, L3): the kernel side sees the connection end without `bye`,
//! kills the shim's process group and sweeps by token, and reports honestly whether the tree is
//! confirmed dead. This test process plays the kernel, so it becomes a child subreaper (a separate
//! test binary, because that changes the whole process).
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use contain::common::{Identity, SHIM_AUTH_LIMIT, ShimStdio, Token};
use contain::linux::control::{ControlServer, ControlSocket, Placement};
use contain::posix::{self, Claim, Pinned, Signal, Verified};

const ROLE_SHIM: &str = "CONTAIN_TEST_SHIM_ARGV";
const ROLE_NONDUMPABLE: &str = "CONTAIN_TEST_NONDUMPABLE";
const LIMIT: Duration = Duration::from_secs(10);

/// Both tests share this process as child subreaper, so run them one at a time to keep adopted
/// children from leaking across tests.
static SUBREAPER_LOCK: Mutex<()> = Mutex::new(());

/// Role entry: runs the shim or a non-dumpable detached child when this binary was re-executed for
/// that.
#[test]
fn shim_entry() {
    if let Some(pid_file) = std::env::var_os(ROLE_NONDUMPABLE) {
        let pid_file = PathBuf::from(pid_file);
        // SAFETY: `setsid` takes no pointers and moves this test child into a new session.
        assert_ne!(unsafe { libc::setsid() }, -1, "setsid failed: {}", std::io::Error::last_os_error());
        // SAFETY: `PR_SET_DUMPABLE` with arg2 = 0 takes only integers and hides `/proc/<pid>/environ`.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0, "prctl failed: {}", std::io::Error::last_os_error());
        let tmp = pid_file.with_extension("tmp");
        fs::write(&tmp, format!("{}\n", std::process::id())).unwrap();
        fs::rename(&tmp, &pid_file).unwrap();
        thread::sleep(Duration::from_secs(300));
        std::process::exit(0);
    }
    if let Some(argv) = std::env::var_os(ROLE_SHIM) {
        let argv: Vec<String> = serde_json::from_str(argv.to_str().unwrap()).unwrap();
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        std::process::exit(contain::shim_unix::divert(&argv).expect("a shim command line"));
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
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat[stat.rfind(')').unwrap() + 1..].trim_start().starts_with('Z'),
        Err(_) => true,
    }
}

fn read_pid(file: &Path) -> u32 {
    assert!(until(LIMIT, || fs::read_to_string(file).is_ok_and(|t| t.ends_with('\n'))), "{} written", file.display());
    fs::read_to_string(file).unwrap().trim().parse().unwrap()
}

fn ppid_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(1)?.parse().ok()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-loss-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_member_that_kills_its_shim_is_found_killed_and_reported() {
    let _serial = SUBREAPER_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    contain::linux::set_child_subreaper().unwrap();
    let me = std::process::id();
    let out = scratch("kill-shim");
    let server = ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap();
    let token = Token::generate().unwrap();
    // The CLI starts a setsid grandchild, then kills the shim (its parent) and keeps running.
    let script = r#"setsid sh -c 'echo $$ > "$OUT/gc.tmp"; mv "$OUT/gc.tmp" "$OUT/gc"; exec sleep 300' & echo $$ > "$OUT/cli.tmp"; mv "$OUT/cli.tmp" "$OUT/cli"; sleep 0.3; kill -9 $PPID; exec sleep 300"#;
    let launch = server.prepare_shim(ShimStdio::Pipes, token, "/bin/sh".into(), vec!["-c".into(), script.into()]).unwrap();
    let argv: Vec<String> = launch.args.iter().map(|a| a.to_str().unwrap().to_string()).collect();
    let shim = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .envs(launch.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .env("OUT", &out)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    let not_before = posix::start_time(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();
    let (cli, gc) = (read_pid(&out.join("cli")), read_pid(&out.join("gc")));

    // The kernel notices at once: end of file, and no `bye` came first.
    let mut ended_without_bye = false;
    let deadline = Instant::now() + LIMIT;
    loop {
        match link.recv(Some(deadline)).unwrap() {
            None => {
                ended_without_bye = true;
                break;
            }
            Some(contain::common::protocol::ShimMessage::Bye { .. }) => break,
            Some(_) => {}
        }
    }
    assert!(ended_without_bye);
    assert!(pinned.wait_exit().unwrap().signal == Some(libc::SIGKILL), "the shim was killed");
    assert!(!dead(cli) && !dead(gc), "the escaped members are still running before the sweep");

    let claim = Claim {
        group: Some(pinned.pid()),
        adopted_by: Some(me),
        tokens: vec![token],
        not_before,
        uid: Some(posix::own_uid()),
        skip: vec![me],
        ..Claim::default()
    };
    let swept = posix::sweep(Some(&pinned), &claim, LIMIT).unwrap();
    eprintln!("sweep after the shim was killed: {swept:?}");
    assert!(swept.group_killed, "the shim's group (with the CLI) was killed");
    assert!(until(LIMIT, || dead(cli) && dead(gc)), "CLI {cli} and setsid grandchild {gc} are dead");
    let settled = posix::sweep(Some(&pinned), &claim, Duration::ZERO).unwrap();
    assert!(settled.confirmed(), "nothing left, nothing unattributed: {settled:?}");

    pinned.reap().unwrap();
    // Reap whatever was adopted by us.
    for entry in contain::linux::adopted_children(&Default::default()).unwrap() {
        let _ = contain::linux::reap_adopted(&entry);
    }
    drop(shim);
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn a_nondumpable_escaped_member_is_reported_unattributed_and_not_killed() {
    struct Cleanup {
        nd: Option<Identity>,
        out: PathBuf,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(id) = self.nd {
                contain::posix::signal_all(&[id], Signal::Kill);
                let _ = until(LIMIT, || dead(id.pid));
            }
            if let Ok(adopted) = contain::linux::adopted_children(&Default::default()) {
                for entry in adopted {
                    let _ = contain::linux::reap_adopted(&entry);
                }
            }
            let _ = fs::remove_dir_all(&self.out);
        }
    }

    let _serial = SUBREAPER_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    contain::linux::set_child_subreaper().unwrap();
    let me = std::process::id();
    let out = scratch("nondump");
    let mut cleanup = Cleanup { nd: None, out: out.clone() };
    let server = ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap();
    let token = Token::generate().unwrap();
    let exe = std::env::current_exe().unwrap();
    // Start a child that calls setsid + prctl(PR_SET_DUMPABLE, 0), wait until it writes its pid,
    // then kill the shim and exit so the child is adopted by this test process (subreaper).
    let script = r#"env -u CONTAIN_TEST_SHIM_ARGV CONTAIN_TEST_NONDUMPABLE="$OUT/nd" "$NONDUMP_EXE" --exact shim_entry --nocapture --test-threads=1 --quiet & while [ ! -f "$OUT/nd" ]; do sleep 0.05; done; kill -9 $PPID; exit 0"#;
    let launch = server.prepare_shim(ShimStdio::Pipes, token, "/bin/sh".into(), vec!["-c".into(), script.into()]).unwrap();
    let argv: Vec<String> = launch.args.iter().map(|a| a.to_str().unwrap().to_string()).collect();
    let shim = Command::new(&exe)
        .args(["--exact", "shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, serde_json::to_string(&argv).unwrap())
        .env_remove(ROLE_NONDUMPABLE)
        .envs(launch.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .env("OUT", &out)
        .env("NONDUMP_EXE", &exe)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pinned = Pinned::group_leader(shim.id()).unwrap();
    let not_before = posix::start_time(shim.id()).unwrap();
    server.gate().bind_pid(&launch.key, shim.id());
    let mut link = server.wait_for(shim.id(), SHIM_AUTH_LIMIT).unwrap();

    let nondump = read_pid(&out.join("nd"));
    cleanup.nd = posix::identity_of(nondump).unwrap();
    let nd_id = cleanup.nd.expect("non-dumpable child is alive");

    // Wait for the shim to be killed and the connection to end without `bye`.
    let mut ended_without_bye = false;
    let deadline = Instant::now() + LIMIT;
    loop {
        match link.recv(Some(deadline)).unwrap() {
            None => {
                ended_without_bye = true;
                break;
            }
            Some(contain::common::protocol::ShimMessage::Bye { .. }) => break,
            Some(_) => {}
        }
    }
    assert!(ended_without_bye);
    assert_eq!(pinned.wait_exit().unwrap().signal, Some(libc::SIGKILL));
    assert!(until(LIMIT, || ppid_of(nondump) == Some(me)), "non-dumpable child {nondump} adopted by subreaper {me}");
    assert!(posix::read_token(nondump).is_err(), "non-dumpable process's environ must be unreadable");

    let claim = Claim {
        group: Some(pinned.pid()),
        adopted_by: Some(me),
        tokens: vec![token],
        not_before,
        uid: Some(posix::own_uid()),
        skip: vec![me],
        ..Claim::default()
    };
    let swept = posix::sweep(Some(&pinned), &claim, Duration::from_millis(200)).unwrap();
    assert!(!swept.confirmed(), "unattributable candidate keeps sweep unconfirmed: {swept:?}");
    assert!(swept.unattributed.iter().any(|i| i.pid == nondump), "expected {nondump} in unattributed: {swept:?}");
    assert!(!dead(nondump), "unattributed process must not be signalled");

    // Clean up through the verified handle, then reap everything.
    let verified = Verified::open(&nd_id).unwrap().expect("still the same process");
    assert!(verified.signal(Signal::Kill).unwrap());
    assert!(until(LIMIT, || dead(nondump)));
    cleanup.nd = None;
    pinned.reap().unwrap();
    for entry in contain::linux::adopted_children(&Default::default()).unwrap() {
        let _ = contain::linux::reap_adopted(&entry);
    }
    drop(shim);
}
