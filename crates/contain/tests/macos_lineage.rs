//! CT1: descent as evidence for the processes whose environment macOS withholds
//! (`contain::macos::Lineage`), on real processes. Holds with System Integrity Protection on and off;
//! what differs is asserted for each case.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};

use contain::common::lineage::{Kin, Kinship};
use contain::common::{HowFound, Identity, StartTime, TOKEN_ENV, Token};
use contain::macos::Lineage;
use contain::posix::{self, Claim, Signal};

mod support;
use support::macos::{system_environments_are_given, untouched};

/// Ends a process this test started and nobody else may have ended.
struct Ends(Identity);

impl Drop for Ends {
    fn drop(&mut self) {
        posix::signal_all(&[self.0], Signal::Kill);
    }
}

/// `/bin/sh` in a session of its own that says it is ready (it runs the program it will stay, and
/// can be looked at) and, told to go on, leaves a `/bin/sleep` behind and exits.
struct Shell(Child, BufReader<ChildStdout>);

impl Shell {
    fn start(token: Option<&Token>) -> Self {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo ready; read _; /bin/sleep 300 </dev/null >/dev/null 2>&1 & echo $!"]);
        cmd.env_remove(TOKEN_ENV).stdin(Stdio::piped()).stdout(Stdio::piped());
        if let Some(token) = token {
            cmd.env(TOKEN_ENV, token.to_hex());
        }
        // SAFETY: `setsid` is async-signal-safe and the closure touches nothing else.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        let mut child = cmd.spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        Self(child, out)
    }

    fn leave_a_sleep(mut self) -> Ends {
        self.0.stdin.take().unwrap().write_all(b"\n").unwrap();
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        let pid = line.trim().parse().unwrap();
        let left = Ends(posix::identity_of(pid).unwrap().expect("the sleep runs"));
        assert!(self.0.wait().unwrap().success());
        let row = *posix::process_table().unwrap().entries.iter().find(|e| e.pid == pid).unwrap();
        assert_eq!(row.ppid, 1, "an orphan");
        left
    }
}

fn own_sleep() -> (Child, Identity) {
    let child = Command::new("/bin/sleep").arg("300").env_remove(TOKEN_ENV).stdin(Stdio::null()).process_group(0).spawn().unwrap();
    let id = posix::identity_of(child.id()).unwrap().unwrap();
    (child, id)
}

#[test]
fn an_orphan_of_the_root_is_ours_and_the_users_own_program_is_not() {
    let lineage = Lineage::before_start();
    let root = Shell::start(None);
    lineage.follow(root.0.id());
    let (mut users, users_id) = own_sleep();
    let left = root.leave_a_sleep();

    let mut scan = lineage.after_table();
    assert_eq!(scan.kin(&left.0), Kin::Ours);
    assert_eq!(scan.kin(&users_id), Kin::Stranger, "started by this test, not by the root");
    let reused = Identity::new(left.0.pid, StartTime(left.0.start.0 - 1));
    assert_eq!(scan.kin(&reused), Kin::Unknown, "same pid, another start time: not claimed");

    users.kill().unwrap();
    users.wait().unwrap();
    assert_eq!(scan.kin(&users_id), Kin::Gone);
}

/// The token rule and descent together, as the executor terminals use them.
#[test]
fn members_with_descent_claims_the_orphan_by_whatever_this_mac_shows() {
    let given = system_environments_are_given();
    let token = Token::generate().unwrap();
    let lineage = Lineage::before_start();
    let root = Shell::start(Some(&token));
    lineage.follow(root.0.id());
    let not_before = posix::start_time(root.0.id()).unwrap();
    let (mut users, users_id) = own_sleep();
    let left = root.leave_a_sleep();

    let claim = Claim { tokens: vec![token], not_before, uid: Some(posix::own_uid()), ..Claim::default() };
    let (found, _) = posix::members_with(&claim, &lineage).unwrap();
    let how = |id: &Identity| found.iter().find(|m| m.id == *id).map(|m| m.how_found);
    assert_eq!(how(&left.0), Some(if given { HowFound::Token } else { HowFound::Subtree }));
    assert_eq!(how(&users_id), None);
    assert_eq!(found.len(), 1, "{found:?}");
    let ids: Vec<Identity> = found.iter().map(|m| m.id).collect();
    assert_eq!(posix::signal_all(&ids, Signal::Kill), (1, 0));
    assert!(untouched(&users_id));
    users.kill().unwrap();
    users.wait().unwrap();
}

/// An orphan whose parent was never seen. Nobody can tell whose it is without its environment: it
/// is not signalled, and the tree is not called empty.
#[test]
fn an_orphan_of_an_unseen_parent_is_never_a_member_and_keeps_the_tree_unconfirmed() {
    let given = system_environments_are_given();
    let not_before = posix::start_time(std::process::id()).unwrap();
    // Not following anything, so this only knows what ran before.
    let lineage = Lineage::before_start();
    let left = Shell::start(None).leave_a_sleep();
    assert_eq!(lineage.after_table().kin(&left.0), Kin::Unknown);

    let claim = Claim { tokens: vec![Token::generate().unwrap()], not_before, uid: Some(posix::own_uid()), ..Claim::default() };
    let (found, complete) = posix::members_with(&claim, &lineage).unwrap();
    assert!(found.iter().all(|m| m.id != left.0), "{found:?}");
    if given {
        assert_eq!(posix::read_token(left.0.pid).unwrap(), None, "read, and there is no token");
    }
    assert!(!complete, "unknown is not empty, whether the environment was read or not");
    let ids: Vec<Identity> = found.iter().map(|m| m.id).collect();
    posix::signal_all(&ids, Signal::Stop);
    assert!(untouched(&left.0));
}
