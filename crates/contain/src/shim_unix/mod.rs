//! The Unix containment shim (`--contain-shim`, design `stage1-process-containment.md` 2.2,
//! 2.2.1, MSH). Owned by K1a (8.2).
//!
//! Two ways to stand in front of a CLI ([`crate::common::ShimStdio`]): on Linux, either on a
//! pseudoterminal for executor terminals (the kernel starts it through portable-pty, so it is the
//! session leader), or with plain pipes for the process layer (the caller starts it as the leader
//! of a new process group); on macOS, plain pipes only (executor terminals start directly, with
//! a [guard](../macos/guard/index.html) beside them that acts only once the kernel is dead). In order it:
//!
//! 1. reads [`SHIM_ADDR_ENV`] and [`SHIM_KEY_ENV`] (both are kept out of the CLI's environment);
//! 2. ignores `SIGHUP`, `SIGTERM`, `SIGINT` and `SIGQUIT` for itself (K1v V12: a Ctrl+C on the
//!    terminal reaches the whole foreground group, and the shim must survive it);
//! 3. on Linux becomes a child subreaper, so every orphaned descendant of the CLI is re-parented
//!    to it (macOS has no subreaper; there the shim finds members by subtree, process group,
//!    session, environment token and recorded descent);
//! 4. connects to the kernel (5 s, every 50 ms), sends `hello` with
//!    [`crate::common::protocol::PROTOCOL_VERSION`], waits
//!    for `go` (5 s); any failure ends it with exit code 125 and one line on standard error, and
//!    the CLI is never started;
//! 5. starts the CLI in the shim's own process group (on a terminal: the foreground group) with
//!    those four signals reset to their defaults between fork and exec, so the CLI does not
//!    inherit "ignored" (K1v V12), and with [`TOKEN_ENV`] set; with pipes it then points its own
//!    standard descriptors at `/dev/null`, so the caller's pipes end when the CLI's tree closes
//!    them;
//! 6. reaps every child (`waitpid(-1)` is safe here: all its children are the executor's), reports
//!    the CLI's exit once, keeps running and answers `list`, `signal`, `kill-tree` and `exit`;
//! 7. empties its subtree before leaving: every round stops all members (`SIGSTOP`, so nothing
//!    forks while it is being killed), then kills them, for at most 5 s; `bye` tells the kernel
//!    whether the subtree was seen empty and how many members were left;
//! 8. on end of file or an error on the connection (the kernel died) empties its subtree the same
//!    way and exits with 137.

use std::ffi::OsString;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::common::{SHIM_ADDR_ENV, SHIM_KEY_ENV, TOKEN_ENV};
use crate::common::{SHIM_SETUP_FAILED, ShimLine};

/// Writes one line for the person looking at the terminal.
fn say(text: &str) {
    eprintln!("[agentflagship containment shim] {text}");
}

/// The shim entry for `main`: `None` when `argv` (arguments without the program name) is not a
/// shim command line; otherwise runs the shim and returns its exit code.
pub fn divert(argv: &[OsString]) -> Option<i32> {
    #[cfg(target_os = "macos")]
    if let Some(code) = crate::macos::guard::divert(argv) {
        return Some(code);
    }
    match ShimLine::parse(argv)? {
        Ok(args) => Some(run(args)),
        Err(reason) => {
            say(&format!("bad command line: {reason}"));
            Some(SHIM_SETUP_FAILED)
        }
    }
}

/// Runs the shim for `args` and returns the exit code to leave with.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run(args: ShimLine) -> i32 {
    unix::run(args)
}

/// Other Unix targets have no shim.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn run(args: ShimLine) -> i32 {
    let _ = args;
    say("the containment shim only exists on Linux and macOS");
    SHIM_SETUP_FAILED
}

#[cfg(target_os = "macos")]
pub(crate) use unix::ignore_shielded;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::io::{self, Read};
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant};

    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

    use super::{SHIM_ADDR_ENV, SHIM_KEY_ENV, TOKEN_ENV, say};
    use crate::common::closing::Closing;
    #[cfg(target_os = "linux")]
    use crate::common::closing::Parents;
    #[cfg(target_os = "linux")]
    use crate::common::descendants;
    use crate::common::protocol::{KernelMessage, MAX_MESSAGE, PROTOCOL_VERSION, ShimMessage, TreeSignal, decode_line, write_message};
    use crate::common::scan::DrainConfirm;
    #[cfg(target_os = "macos")]
    use crate::common::scan::{ScanEntry, TokenRead, scan_macos_subtree};
    use crate::common::stop::Reading;
    use crate::common::{
        Identity, PAUSE_LIMIT, Pid, SHIM_CONNECT_LIMIT, SHIM_CONNECT_RETRY, SHIM_DRAIN_LIMIT, SHIM_GO_LIMIT, SHIM_KERNEL_GONE,
        SHIM_SETUP_FAILED, ShimKey, ShimLine, ShimStdio,
    };
    #[cfg(target_os = "macos")]
    use crate::common::{StartTime, Token};
    #[cfg(target_os = "macos")]
    use crate::macos::Lineage;
    use crate::posix::control::Address;
    #[cfg(target_os = "linux")]
    use crate::posix::nobody_new;
    use crate::posix::process_table;
    #[cfg(target_os = "macos")]
    use crate::posix::{Claim, closed_by_descent, own_pid, own_uid, read_token, start_time};
    use crate::posix::{ExitInfo, Signal, children_first, signal_all, stands, stop_within_limit};

    /// The four signals the shim ignores for itself and resets for the CLI (2.2, K1v V12).
    const SHIELDED: [libc::c_int; 4] = [libc::SIGHUP, libc::SIGTERM, libc::SIGINT, libc::SIGQUIT];

    pub(crate) fn ignore_shielded() {
        for sig in SHIELDED {
            // SAFETY: installing SIG_IGN for a catchable signal has no memory effects and is
            // always valid; no handler function is involved.
            unsafe { libc::signal(sig, libc::SIG_IGN) };
        }
    }

    fn fail(text: &str) -> i32 {
        say(text);
        SHIM_SETUP_FAILED
    }

    /// Points descriptors 0, 1 and 2 at `/dev/null` (pipe mode, after the CLI started or failed to
    /// start), so the caller's pipes are held only by the CLI's tree.
    fn release_stdio() {
        let Ok(null) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/null") else { return };
        let null_fd = std::os::fd::AsRawFd::as_raw_fd(&null);
        for target in 0..3 {
            if null_fd == target {
                continue;
            }
            loop {
                // SAFETY: `dup2` onto one of the standard descriptors, from a descriptor we own
                // and keep open for the duration of the call; it touches no memory.
                let r = unsafe { libc::dup2(null_fd, target) };
                if r >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    break;
                }
            }
        }
        if null_fd < 3 {
            // `null` already occupies a standard descriptor; dropping it would close that fd.
            std::mem::forget(null);
        }
    }

    pub(super) fn run(args: ShimLine) -> i32 {
        let Some(address) = std::env::var_os(SHIM_ADDR_ENV).as_deref().and_then(Address::from_env) else {
            return fail("no kernel address; not starting the program");
        };
        let Some(key) = std::env::var(SHIM_KEY_ENV).ok().as_deref().and_then(ShimKey::parse) else {
            return fail("no shim key; not starting the program");
        };
        #[cfg(target_os = "macos")]
        if args.stdio != ShimStdio::Pipes {
            return fail("only pipe-mode containment shim is supported on macOS");
        }
        // With pipes the caller pins this process as a group leader and signals the group; refuse
        // to run any other way (on a terminal portable-pty made it a session leader).
        if args.stdio == ShimStdio::Pipes && nix::unistd::getpgrp() != nix::unistd::getpid() {
            return fail("not the leader of its own process group (start it with process_group(0)); not starting the program");
        }
        ignore_shielded();
        #[cfg(target_os = "linux")]
        if let Err(e) = crate::linux::set_child_subreaper() {
            return fail(&format!("cannot become a child subreaper ({e}); not starting the program"));
        }
        let stream = match connect(&address) {
            Ok(stream) => stream,
            Err(e) => return fail(&format!("cannot reach the kernel ({e}); not starting the program")),
        };
        let mut link = Link::new(stream);
        if let Err(e) = link.handshake(&key) {
            return fail(&format!("the kernel did not let the program start ({e})"));
        }

        let mut cmd = Command::new(&args.program);
        cmd.args(&args.args).env_remove(SHIM_ADDR_ENV).env_remove(SHIM_KEY_ENV).env(TOKEN_ENV, args.token.to_hex());
        // SAFETY: the closure runs in the forked child before exec and only calls `signal`, which
        // is async-signal-safe; it allocates nothing and touches no locks.
        unsafe {
            cmd.pre_exec(|| {
                for sig in SHIELDED {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        #[cfg(target_os = "macos")]
        let not_before = start_time(own_pid()).ok().flatten();
        // Before the CLI: everything that runs now is not a descendant of this process.
        #[cfg(target_os = "macos")]
        let lineage = Lineage::before_start();
        let mut shim = Shim {
            link,
            cli: None,
            cli_exit: None,
            #[cfg(target_os = "macos")]
            token: args.token,
            #[cfg(target_os = "macos")]
            not_before,
            #[cfg(target_os = "macos")]
            lineage,
        };
        match cmd.spawn() {
            Ok(child) => {
                #[cfg(target_os = "macos")]
                shim.lineage.follow(own_pid());
                // Reaped below with waitpid(-1); std's `Child` never reaps on drop.
                shim.cli = Some(child.id());
                if args.stdio == ShimStdio::Pipes {
                    release_stdio();
                }
            }
            Err(e) => {
                // std's `spawn` (fork and exec, because of `pre_exec`) fails only when there was no
                // fork, or when the forked child reported that it could not exec and has been
                // reaped. That child ran nothing but the closure above.
                #[cfg(target_os = "macos")]
                shim.lineage.never_started();
                say(&format!("cannot start {}: {e}", args.program.to_string_lossy()));
                if args.stdio == ShimStdio::Pipes {
                    release_stdio();
                }
                shim.cli_exit = Some(ExitInfo::exited(127));
                if shim.link.send(&cli_exited(ExitInfo::exited(127))).is_err() {
                    return shim.kernel_gone();
                }
            }
        }
        shim.serve()
    }

    fn cli_exited(exit: ExitInfo) -> ShimMessage {
        ShimMessage::Exited { code: exit.code, signal: exit.signal }
    }

    fn connect(address: &Address) -> io::Result<UnixStream> {
        let deadline = Instant::now() + SHIM_CONNECT_LIMIT;
        loop {
            match address.connect() {
                Ok(stream) => return Ok(stream),
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => thread::sleep(SHIM_CONNECT_RETRY),
            }
        }
    }

    /// The shim's end of the control connection: non-blocking reads split into lines.
    struct Link {
        stream: UnixStream,
        buf: Vec<u8>,
        eof: bool,
    }

    impl Link {
        fn new(stream: UnixStream) -> Self {
            Self { stream, buf: Vec::new(), eof: false }
        }

        fn send(&mut self, message: &ShimMessage) -> io::Result<()> {
            self.stream.set_nonblocking(false)?;
            write_message(&mut self.stream, message)
        }

        fn handshake(&mut self, key: &ShimKey) -> io::Result<()> {
            self.send(&ShimMessage::Hello { key: key.to_hex(), pid: std::process::id(), version: PROTOCOL_VERSION })?;
            let deadline = Instant::now() + SHIM_GO_LIMIT;
            loop {
                if let Some(message) = self.next_message()? {
                    return match message {
                        KernelMessage::Go => Ok(()),
                        KernelMessage::Refused { reason } => {
                            Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("refused: {reason}")))
                        }
                        other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("expected go, got {other:?}"))),
                    };
                }
                if self.eof {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "no go within 5 s"));
                }
                self.wait_readable(left)?;
            }
        }

        /// Waits until the socket is readable or `limit` passes.
        fn wait_readable(&self, limit: Duration) -> io::Result<()> {
            let ms = u16::try_from(limit.as_millis().max(1)).unwrap_or(u16::MAX);
            let mut fds = [PollFd::new(self.stream.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, PollTimeout::from(ms)) {
                Ok(_) | Err(nix::errno::Errno::EINTR) => Ok(()),
                Err(e) => Err(e.into()),
            }
        }

        /// Reads what is available without blocking and returns one complete message, if any.
        /// Sets `eof` at end of file.
        fn next_message(&mut self) -> io::Result<Option<KernelMessage>> {
            if let Some(line) = self.take_line()? {
                return decode_line(&line).map(Some);
            }
            if self.eof {
                return Ok(None);
            }
            self.stream.set_nonblocking(true)?;
            let mut chunk = [0u8; 4096];
            loop {
                match self.stream.read(&mut chunk) {
                    Ok(0) => {
                        self.eof = true;
                        break;
                    }
                    Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
                if self.buf.len() > MAX_MESSAGE {
                    break;
                }
            }
            match self.take_line()? {
                Some(line) => decode_line(&line).map(Some),
                None if self.eof && !self.buf.is_empty() => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "message cut off")),
                None => Ok(None),
            }
        }

        fn take_line(&mut self) -> io::Result<Option<Vec<u8>>> {
            match self.buf.iter().position(|&b| b == b'\n') {
                Some(at) => Ok(Some(self.buf.drain(..=at).collect())),
                None if self.buf.len() >= MAX_MESSAGE => Err(io::Error::new(io::ErrorKind::InvalidData, "message too long")),
                None => Ok(None),
            }
        }
    }

    struct Shim {
        link: Link,
        cli: Option<Pid>,
        cli_exit: Option<ExitInfo>,
        #[cfg(target_os = "macos")]
        token: Token,
        #[cfg(target_os = "macos")]
        not_before: Option<StartTime>,
        #[cfg(target_os = "macos")]
        lineage: Lineage,
    }

    impl Shim {
        /// The live members of the subtree (the shim itself excluded), parents first, each with whether it is
        /// stopped, and whether the table was read completely and nobody slipped through: whoever is new, or has a parent
        /// that the table lacks, is proven to be below somebody else. For that nobody is looked at again after `until`.
        #[cfg(target_os = "linux")]
        fn read_subtree(&self, until: Instant) -> io::Result<Reading> {
            let table = process_table()?;
            let records: Vec<_> = table.entries.iter().map(|e| e.record()).collect();
            let live: std::collections::HashMap<Pid, _> = table.entries.iter().filter(|e| !e.zombie).map(|e| (e.pid, e)).collect();
            let me = std::process::id();
            let tree = descendants(me, &records);
            let members = tree.iter().filter_map(|r| live.get(&r.pid)).map(|e| (e.identity(), stands(e, &table.entries))).collect();
            Ok(Reading::new(members, table.unreadable == 0, || {
                let mut parents = Parents::new(me, &records);
                let seen = table.seen(|pid| parents.below(pid).map(|below| !below));
                nobody_new(seen, |e| parents.stranger(e.pid, e.ppid, crate::linux::parent_of), Some(until))
            }))
        }

        /// The live members belonging to this shim on macOS (the shim itself excluded): live
        /// descendants, same process group, same session, and any same-user process that started no
        /// earlier than the shim and carries this shim's token (catches `setsid` / double-forked
        /// descendants reparented to PID 1) or is known to descend from the shim
        /// ([`crate::macos::Lineage`]; programs that dropped the token, and the system's own, whose
        /// environment is withheld with System Integrity Protection on).
        ///
        /// If such a process has no token, or its environment is not given, and nothing is known
        /// about its descent, the scan is marked incomplete so `drain()` keeps polling and never falsely
        /// reports `drained: true`; the process is not signalled. `until` as on Linux.
        #[cfg(target_os = "macos")]
        fn read_subtree(&self, until: Instant) -> io::Result<Reading> {
            let me = own_pid();
            let uid = own_uid();
            let table = process_table()?;
            let entries: Vec<ScanEntry> = table
                .entries
                .iter()
                .map(|e| ScanEntry { pid: e.pid, ppid: e.ppid, pgid: e.pgid, sid: e.sid, uid: e.uid, start: e.start, zombie: e.zombie })
                .collect();
            let mut descent = self.lineage.after_table();
            let scan = scan_macos_subtree(
                &entries,
                table.unreadable,
                me,
                uid,
                self.token,
                self.not_before,
                |pid| TokenRead::from_result(read_token(pid)),
                &mut descent,
            );
            let stopped: std::collections::HashSet<Pid> =
                table.entries.iter().filter(|e| stands(e, &table.entries)).map(|e| e.pid).collect();
            let strangers = scan.strangers.clone();
            // The shim leads the group and the session that its members are in.
            let claim = Claim { group: Some(me), tokens: vec![self.token], uid: Some(uid), ..Claim::default() };
            Ok(scan.reading(&stopped, || closed_by_descent(&table, &strangers, &claim, &mut descent, Some(until))))
        }

        /// The live members of the subtree and whether they are all of it. That nobody is there is only said by a reading
        /// that nobody slipped through, and `until` is the time for that.
        fn subtree(&self, until: Instant) -> (Vec<Identity>, bool) {
            match self.read_subtree(until) {
                Ok(Reading { members, complete, closed }) => {
                    let all = complete && (closed == Closing::Closed || !members.is_empty());
                    (members.into_iter().map(|(id, _)| id).collect(), all)
                }
                Err(_) => (Vec::new(), false),
            }
        }

        /// Whom to signal now. The table is read once: whether that is everybody is not asked.
        fn there(&self) -> Vec<Identity> {
            self.subtree(Instant::now()).0
        }

        /// How many were signalled, and how many were not that should have been.
        fn signal_tree(&self, signal: Signal) -> (u32, u32) {
            match signal {
                // A member may start others while it is being stopped; all of them, or the kernel lets them go on.
                Signal::Stop => match stop_within_limit(&mut Vec::new(), |until| self.read_subtree(until)) {
                    Ok(members) => (u32::try_from(members).unwrap_or(u32::MAX), 0),
                    Err(_) => (0, 1),
                },
                Signal::Kill => signal_all(&children_first(self.there()), signal),
                _ => signal_all(&self.there(), signal),
            }
        }

        /// Reaps every exited child. Returns whether the CLI's exit was seen just now.
        fn reap(&mut self) -> bool {
            let mut cli_now = false;
            loop {
                let mut status = 0;
                // SAFETY: `status` is a valid, writable int for the duration of the call. Reaping
                // any child is correct here: every child of the shim belongs to the executor.
                let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
                if pid <= 0 {
                    if pid == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return cli_now;
                }
                if self.cli == Some(pid as Pid) && self.cli_exit.is_none() {
                    self.cli_exit = Some(ExitInfo::from_wait_status(status));
                    cli_now = true;
                }
            }
        }

        /// Empties the subtree, at most [`SHIM_DRAIN_LIMIT`]: each round stops every member first
        /// (a stopped process cannot fork, so a fork bomb cannot outrun the kill), then kills the
        /// members found after that, then reaps. `None`: the subtree was seen empty in a whole process table on two
        /// consecutive scans (M1). Otherwise who was still seen at the end, which may be nobody.
        fn drain(&mut self) -> Option<Vec<Identity>> {
            let deadline = Instant::now() + SHIM_DRAIN_LIMIT;
            let mut confirm = DrainConfirm::default();
            loop {
                self.reap();
                let (left, complete) = self.subtree(deadline);
                if confirm.record(left.is_empty(), complete) {
                    return None;
                }
                if left.is_empty() && complete {
                    if Instant::now() >= deadline {
                        return Some(left);
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                if Instant::now() >= deadline {
                    return Some(left);
                }
                signal_all(&left, Signal::Stop);
                signal_all(&children_first(self.there()), Signal::Kill);
                thread::sleep(Duration::from_millis(20));
            }
        }

        fn kernel_gone(&mut self) -> i32 {
            match self.drain() {
                None => {}
                Some(left) if left.is_empty() => say("the kernel is gone and it could not be confirmed that the subtree is empty"),
                Some(left) => say(&format!("the kernel is gone and {} process(es) of the subtree are still alive", left.len())),
            }
            SHIM_KERNEL_GONE
        }

        fn exit_code(&self) -> i32 {
            self.cli_exit.map_or(SHIM_KERNEL_GONE, |e| e.conventional_code())
        }

        fn serve(mut self) -> i32 {
            loop {
                if self.reap()
                    && let Some(exit) = self.cli_exit
                    && self.link.send(&cli_exited(exit)).is_err()
                {
                    return self.kernel_gone();
                }
                let message = match self.link.next_message() {
                    Ok(Some(message)) => message,
                    Ok(None) if self.link.eof => return self.kernel_gone(),
                    Ok(None) => {
                        if self.link.wait_readable(Duration::from_millis(50)).is_err() {
                            return self.kernel_gone();
                        }
                        continue;
                    }
                    Err(_) => return self.kernel_gone(),
                };
                let answer = match message {
                    KernelMessage::List => {
                        // The kernel waits for this no longer than for a pause.
                        let (members, complete) = self.subtree(Instant::now() + PAUSE_LIMIT);
                        ShimMessage::members_capped(members, complete)
                    }
                    KernelMessage::Signal { signal } => {
                        let (signalled, failed) = self.signal_tree(Signal::from(signal));
                        ShimMessage::Signalled { signalled, failed }
                    }
                    KernelMessage::KillTree => {
                        let (signalled, failed) = self.signal_tree(Signal::from(TreeSignal::Forced));
                        ShimMessage::Signalled { signalled, failed }
                    }
                    KernelMessage::Exit => {
                        let left = self.drain();
                        let _ = self.link.send(&ShimMessage::bye(self.exit_code(), left.as_ref().map(Vec::len)));
                        let code = self.exit_code();
                        return code;
                    }
                    // Not expected after the handshake; ignore rather than die.
                    KernelMessage::Go | KernelMessage::Refused { .. } => continue,
                };
                if self.link.send(&answer).is_err() {
                    return self.kernel_gone();
                }
            }
        }
    }
}
