//! Ends an executor terminal's tree when the kernel dies (PK2). On macOS the executor CLI starts
//! directly, without a shim, so nothing used to be left to end its tree once the kernel had been
//! killed. The guard is this same program in a process of its own, started before the CLI:
//!
//! 1. it records who is there ([`Lineage::before_start`]) and says [`READY`];
//! 2. the kernel starts the CLI and names it (`root <pid> <start time>`); from then on the guard
//!    follows who descends from it;
//! 3. `done` (the kernel released the terminal): the guard leaves and signals nobody;
//! 4. end of file without `done`: the kernel is gone. Only then does the guard signal anybody.
//!
//! While the kernel lives, the guard takes no part in stopping, confirming or releasing.
//!
//! Whom it signals: processes of this user that started after the guard and carry this attempt's
//! token or are recorded as descending from the CLI, and what descends from those; each one again
//! compared by start time right before the signal ([`crate::posix::Verified`]). It never goes by
//! process group or session: with the kernel dead nothing keeps the CLI's pid from being reused.
//! A process nothing is known about is left alone.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

use super::Lineage;
use crate::common::scan::DrainConfirm;
use crate::common::{Identity, Pid, SHIM_DRAIN_LIMIT, SHIM_FLAG, SHIM_KERNEL_GONE, SHIM_SETUP_FAILED, StartTime, Token, same_process};
use crate::posix::{Claim, Signal, kill_members_with, members_with, own_pid, own_uid, signal_all, start_time};

/// The mode word: `--contain-shim guard <token>`.
const MODE: &str = "guard";
/// The guard has recorded who is there; the CLI may start.
const READY: &str = "af-guard-ready";
const DONE: &str = "done";

// ---------------------------------------------------------------------------------------------
// The kernel's side.

/// The kernel's hold on one guard. Dropped without [`TreeGuard::done`], it lets the guard end the
/// tree, as the kernel's death does.
#[derive(Debug)]
pub struct TreeGuard {
    pid: Pid,
    held: Mutex<Option<(Child, ChildStdin)>>,
}

impl TreeGuard {
    /// The arguments that make the kernel binary a guard.
    pub fn args(token: &Token) -> Vec<OsString> {
        vec![SHIM_FLAG.into(), MODE.into(), token.to_hex().into()]
    }

    /// How the guard is started from the kernel's own `program`: out of the reach of the kernel's
    /// terminal, holding neither the kernel's descriptors nor a folder, and with no environment but
    /// `env`: it needs none, and so no scan takes it for a member of anything.
    pub fn command(program: &OsStr, args: &[OsString], env: &[(OsString, OsString)]) -> Command {
        let mut command = Command::new(program);
        command.args(args).env_clear().envs(env.iter().map(|(k, v)| (k, v)));
        command.process_group(0).current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        command
    }

    /// Waits until the guard (`child`, started with [`TreeGuard::command`]) is ready. When it is
    /// not within `limit`, it is ended.
    pub fn ready(mut child: Child, limit: Duration) -> io::Result<TreeGuard> {
        let (Some(input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("the guard has no pipes"));
        };
        match wait_ready(&mut output, limit) {
            Ok(()) => Ok(TreeGuard { pid: child.id(), held: Mutex::new(Some((child, input))) }),
            Err(error) => {
                // Not reaped yet, so the pid is still this child's.
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    pub fn pid(&self) -> Pid {
        self.pid
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<(Child, ChildStdin)>> {
        self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The CLI has started. Without a start time the guard goes by the token only.
    pub fn root(&self, pid: Pid, start: Option<StartTime>) -> io::Result<()> {
        match &mut *self.held() {
            Some((_, input)) => input.write_all(format!("root {pid} {}\n", start.map_or(0, |s| s.0)).as_bytes()),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    /// The tree has been dealt with (or never started): the guard leaves without signalling.
    pub fn done(&self) {
        if let Some((child, mut input)) = self.held().take() {
            let _ = input.write_all(format!("{DONE}\n").as_bytes());
            let_go(child, input);
        }
    }
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some((child, input)) = self.held().take() {
            let_go(child, input);
        }
    }
}

/// Closes the guard's input and reaps it whenever it leaves, without keeping the caller.
fn let_go(mut child: Child, input: ChildStdin) {
    drop(input);
    let _ = thread::Builder::new().name("af-guard-reap".into()).spawn(move || child.wait());
}

fn wait_ready(output: &mut (impl Read + AsFd), limit: Duration) -> io::Result<()> {
    let deadline = Instant::now() + limit;
    let mut said = Vec::new();
    loop {
        // Not the only line: in a test build the test harness writes first.
        if said.split(|&b| b == b'\n').any(|line| line == READY.as_bytes()) {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || said.len() > 4096 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the guard did not get ready"));
        }
        let ms = u16::try_from(left.as_millis().max(1)).unwrap_or(u16::MAX);
        match poll(&mut [PollFd::new(output.as_fd(), PollFlags::POLLIN)], PollTimeout::from(ms)) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        let mut chunk = [0u8; 256];
        match output.read(&mut chunk) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the guard left")),
            Ok(n) => said.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The guard itself.

/// `None` when `argv` is not a guard's command line; otherwise runs the guard.
pub(crate) fn divert(argv: &[OsString]) -> Option<i32> {
    match argv {
        [flag, mode, rest @ ..] if flag == SHIM_FLAG && mode == MODE => Some(match rest {
            [token] => token.to_str().and_then(Token::parse).map_or(SHIM_SETUP_FAILED, run),
            _ => SHIM_SETUP_FAILED,
        }),
        _ => None,
    }
}

fn run(token: Token) -> i32 {
    crate::shim_unix::ignore_shielded();
    let Ok(Some(started)) = start_time(own_pid()) else { return SHIM_SETUP_FAILED };
    // Before the CLI: nobody there now descends from it, the kernel and its other children included.
    let lineage = Lineage::before_start();
    {
        let mut out = io::stdout();
        if out.write_all(format!("{READY}\n").as_bytes()).and_then(|()| out.flush()).is_err() {
            return SHIM_SETUP_FAILED;
        }
    }
    let mut followed = false;
    let mut input = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        // A line that was cut off is the end as well.
        if !matches!(input.read_until(b'\n', &mut line), Ok(n) if n > 0) || line.pop() != Some(b'\n') {
            break;
        }
        let line = String::from_utf8_lossy(&line);
        if line == DONE {
            return 0;
        }
        if !followed && let Some(root) = parse_root(&line) {
            lineage.follow(root.pid);
            // Only whoever is still there under this start time afterwards can have been the one that
            // was looked at: the pid may have passed on if the kernel died right after naming it.
            followed = same_process(&root, start_time(root.pid).ok().flatten());
            if !followed {
                lineage.stop();
            }
        }
    }
    // Descent without a proven root is worth nothing: only the token counts then, and everybody
    // without it is a stranger.
    let lineage = if followed {
        lineage
    } else {
        let nobody = Lineage::before_start();
        nobody.never_started();
        nobody
    };
    let claim = Claim { tokens: vec![token], not_before: Some(started), uid: Some(own_uid()), skip: vec![own_pid()], ..Claim::default() };
    end_tree(&claim, &lineage);
    SHIM_KERNEL_GONE
}

fn parse_root(line: &str) -> Option<Identity> {
    let mut words = line.strip_prefix("root ")?.split(' ');
    let (pid, start) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    (pid > 1 && start > 0 && words.next().is_none()).then(|| Identity::new(pid, StartTime(start)))
}

/// Like the shim's drain: stops every member first, so that nobody forks while it is being killed,
/// then kills children before their parents, until none is left or [`SHIM_DRAIN_LIMIT`] is over.
fn end_tree(claim: &Claim, lineage: &Lineage) {
    let deadline = Instant::now() + SHIM_DRAIN_LIMIT;
    let mut confirm = DrainConfirm::default();
    loop {
        let (members, complete) = members_with(claim, lineage).unwrap_or_default();
        if confirm.record(members.is_empty(), complete) || Instant::now() >= deadline {
            return;
        }
        if !members.is_empty() {
            let ids: Vec<Identity> = members.iter().map(|m| m.id).collect();
            signal_all(&ids, Signal::Stop);
            let _ = kill_members_with(claim, lineage);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_root_line_names_a_root() {
        assert_eq!(parse_root("root 42 1000"), Some(Identity::new(42, StartTime(1000))));
        for bad in
            ["", "root", "root 42", "root 42 0", "root 1 1000", "root 0 1000", "root -5 1000", "root 42 1000 7", "done", "ROOT 42 1000"]
        {
            assert_eq!(parse_root(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_guard_command_line_is_a_guards() {
        assert_eq!(divert(&[]), None);
        assert_eq!(divert(&["--mcp-stdio".into()]), None);
        assert_eq!(divert(&[SHIM_FLAG.into(), "pipe".into()]), None);
        assert_eq!(divert(&[SHIM_FLAG.into(), MODE.into()]), Some(SHIM_SETUP_FAILED));
        assert_eq!(divert(&[SHIM_FLAG.into(), MODE.into(), "nothex".into()]), Some(SHIM_SETUP_FAILED));
    }
}
