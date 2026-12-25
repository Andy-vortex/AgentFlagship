//! The Unix containment shim (`--contain-shim`, design `stage1-process-containment.md` 2.2,
//! 2.2.1, MSH). Owned by K1a (8.2).
//!
//! Two ways to stand in front of a CLI ([`crate::common::ShimStdio`]): on Linux, either on a
//! pseudoterminal for executor terminals (the kernel starts it through portable-pty, so it is the
//! session leader), or with plain pipes for the process layer (the caller starts it as the leader
//! of a new process group); on macOS, plain pipes only (executor terminals start directly without
//! a shim). In order it:
//!
//! 1. reads [`SHIM_ADDR_ENV`] and [`SHIM_KEY_ENV`] (both are kept out of the CLI's environment);
//! 2. ignores `SIGHUP`, `SIGTERM`, `SIGINT` and `SIGQUIT` for itself (K1v V12: a Ctrl+C on the
//!    terminal reaches the whole foreground group, and the shim must survive it);
//! 3. on Linux becomes a child subreaper, so every orphaned descendant of the CLI is re-parented
//!    to it (macOS has no subreaper; there the shim finds members by subtree, process group,
//!    session and environment token);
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
    #[cfg(target_os = "linux")]
    use crate::common::descendants;
    use crate::common::protocol::{KernelMessage, MAX_MESSAGE, PROTOCOL_VERSION, ShimMessage, TreeSignal, decode_line, write_message};
    use crate::common::scan::DrainConfirm;
    #[cfg(target_os = "macos")]
    use crate::common::scan::{ScanEntry, TokenRead, scan_macos_subtree};
    use crate::common::{
        Identity, Pid, SHIM_CONNECT_LIMIT, SHIM_CONNECT_RETRY, SHIM_DRAIN_LIMIT, SHIM_GO_LIMIT, SHIM_KERNEL_GONE, SHIM_SETUP_FAILED,
        ShimKey, ShimLine, ShimStdio,
    };
    #[cfg(target_os = "macos")]
    use crate::common::{StartTime, Token};
    use crate::posix::control::Address;
    use crate::posix::process_table;
    use crate::posix::{ExitInfo, Signal, signal_all};
    #[cfg(target_os = "macos")]
    use crate::posix::{own_pid, own_uid, read_token, start_time};

    /// The four signals the shim ignores for itself and resets for the CLI (2.2, K1v V12).
    const SHIELDED: [libc::c_int; 4] = [libc::SIGHUP, libc::SIGTERM, libc::SIGINT, libc::SIGQUIT];

    fn ignore_shielded() {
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
        let mut shim = Shim {
            link,
            cli: None,
            cli_exit: None,
            #[cfg(target_os = "macos")]
            token: args.token,
            #[cfg(target_os = "macos")]
            not_before,
        };
        match cmd.spawn() {
            Ok(child) => {
                // Reaped below with waitpid(-1); std's `Child` never reaps on drop.
                shim.cli = Some(child.id());
                if args.stdio == ShimStdio::Pipes {
                    release_stdio();
                }
            }
            Err(e) => {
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

    /// How often a pause looks again for members that were started meanwhile.
    const STOP_ROUNDS: usize = 64;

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
    }

    impl Shim {
        /// The live members of the subtree (the shim itself excluded) and whether the table was
        /// read completely.
        #[cfg(target_os = "linux")]
        fn subtree(&self) -> (Vec<Identity>, bool) {
            match process_table() {
                Ok(table) => {
                    let records: Vec<_> = table.entries.iter().map(|e| e.record()).collect();
                    let tree: std::collections::HashSet<Pid> = descendants(std::process::id(), &records).iter().map(|r| r.pid).collect();
                    let live = table.entries.iter().filter(|e| tree.contains(&e.pid) && !e.zombie).map(|e| e.identity()).collect();
                    (live, table.unreadable == 0)
                }
                Err(_) => (Vec::new(), false),
            }
        }

        /// The live members belonging to this shim on macOS (the shim itself excluded): live
        /// descendants, same process group, same session, and any same-user process carrying this
        /// shim's token that started no earlier than the shim (catches `setsid` / double-forked
        /// descendants reparented to PID 1).
        ///
        /// If a same-user non-zombie process starting at or after `not_before` outside the
        /// already-claimed subtree/group/session fails `KERN_PROCARGS2` reading (for example during
        /// an `execve` transition), the scan is marked incomplete so `drain()` keeps polling and
        /// never falsely reports `drained: true`.
        #[cfg(target_os = "macos")]
        fn subtree(&self) -> (Vec<Identity>, bool) {
            let me = own_pid();
            let uid = own_uid();
            match process_table() {
                Ok(table) => {
                    let entries: Vec<ScanEntry> = table
                        .entries
                        .iter()
                        .map(|e| ScanEntry {
                            pid: e.pid,
                            ppid: e.ppid,
                            pgid: e.pgid,
                            sid: e.sid,
                            uid: e.uid,
                            start: e.start,
                            zombie: e.zombie,
                        })
                        .collect();
                    let scan =
                        scan_macos_subtree(&entries, table.unreadable, me, uid, self.token, self.not_before, |pid| match read_token(pid) {
                            Ok(Some(t)) => TokenRead::Token(t),
                            Ok(None) => TokenRead::NoToken,
                            Err(err) if err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH) => TokenRead::Gone,
                            Err(_) => TokenRead::Error,
                        });
                    (scan.members, scan.complete)
                }
                Err(_) => (Vec::new(), false),
            }
        }

        fn signal_tree(&self, signal: Signal) -> (u32, u32) {
            if !matches!(signal, Signal::Stop) {
                return signal_all(&self.subtree().0, signal);
            }
            // A member may fork while the others are being stopped; a stopped one cannot. So look
            // again until there is nobody new.
            let mut seen = std::collections::HashSet::new();
            let (mut signalled, mut failed) = (0, 0);
            for _ in 0..STOP_ROUNDS {
                let new: Vec<Identity> = self.subtree().0.into_iter().filter(|id| seen.insert(*id)).collect();
                if new.is_empty() {
                    return (signalled, failed);
                }
                let (ok, not) = signal_all(&new, signal);
                signalled += ok;
                failed += not;
            }
            (signalled, failed + 1)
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
        /// members found after that, then reaps. Returns `(drained, remaining)`: drained only when
        /// the subtree was seen empty in a whole process table on two consecutive scans (M1).
        fn drain(&mut self) -> (bool, u32) {
            let deadline = Instant::now() + SHIM_DRAIN_LIMIT;
            let mut confirm = DrainConfirm::default();
            loop {
                self.reap();
                let (left, complete) = self.subtree();
                if confirm.record(left.is_empty(), complete) {
                    return (true, 0);
                }
                if left.is_empty() && complete {
                    if Instant::now() >= deadline {
                        return (false, 1);
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                if Instant::now() >= deadline {
                    return (false, u32::try_from(left.len()).unwrap_or(u32::MAX).max(1));
                }
                signal_all(&left, Signal::Stop);
                signal_all(&self.subtree().0, Signal::Kill);
                thread::sleep(Duration::from_millis(20));
            }
        }

        fn kernel_gone(&mut self) -> i32 {
            let (drained, remaining) = self.drain();
            if !drained {
                say(&format!("the kernel is gone and {remaining} process(es) of the subtree are still alive"));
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
                        let (members, complete) = self.subtree();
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
                        let (drained, remaining) = self.drain();
                        let code = self.exit_code();
                        let _ = self.link.send(&ShimMessage::Bye { code, drained, remaining });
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
