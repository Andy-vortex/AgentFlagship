//! The kernel side of the Unix shim's control connection (design 2.2.1, MSH).
//!
//! - [`ControlSocket::bind`]: picks the address (on Linux: abstract name, else `$XDG_RUNTIME_DIR`,
//!   else a fresh `/tmp/af-XXXXXX`; on macOS: `$XDG_RUNTIME_DIR`, else a fresh `/tmp/af-XXXXXX`)
//!   and listens. [`Address::to_env`] is the value of [`crate::common::SHIM_ADDR_ENV`].
//! - [`Gate`]: the one-time keys and the three authentication rules (key, peer uid and pid from
//!   `SO_PEERCRED` on Linux or `getpeereid` + `LOCAL_PEERPID` on macOS, first successful
//!   connection only). Pure bookkeeping, usable from any IO model.
//! - [`ControlServer`]: a ready-made blocking server on std threads (accept, read `hello`, check
//!   with the gate, answer `go`/`refused`, hand the authenticated [`ShimLink`] to whoever waits for
//!   that shim). The kernel may use it as is (from a blocking thread) or drive [`Gate`] and the
//!   [`crate::common::protocol`] functions from its own async runtime.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::fd::AsFd;
#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
#[cfg(target_os = "linux")]
use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

use crate::common::protocol::{KernelMessage, MAX_MESSAGE, PROTOCOL_VERSION, ShimMessage, decode_line, write_message};
use crate::common::{Pid, SHIM_ADDR_ENV, SHIM_AUTH_LIMIT, SHIM_KEY_ENV, ShimKey, ShimLine, ShimStdio, TOKEN_ENV, Token};

/// Longest socket path accepted for a file socket (2.2.1: `sun_path` holds 108 bytes on Linux and
/// 104 bytes on macOS including the trailing NUL; 100 leaves a margin on both).
const MAX_PATH: usize = 100;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex<const N: usize>() -> io::Result<String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("random source: {e}")))?;
    Ok(hex(&bytes))
}

/// Where the kernel listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// Linux abstract namespace, without the leading NUL: `agentflagship/<pid>/<32 hex>`.
    Abstract(String),
    /// A socket file; `dir` is the folder created for it (removed with it), if any.
    Path { socket: PathBuf, dir: Option<PathBuf> },
}

impl Address {
    /// The value of [`crate::common::SHIM_ADDR_ENV`]: `@<name>` for an abstract name, the
    /// absolute path otherwise.
    pub fn to_env(&self) -> String {
        match self {
            Address::Abstract(name) => format!("@{name}"),
            Address::Path { socket, .. } => socket.to_string_lossy().into_owned(),
        }
    }

    /// Parses [`Address::to_env`]'s form.
    pub fn from_env(value: &OsStr) -> Option<Address> {
        let bytes = value.as_bytes();
        match bytes.first()? {
            b'@' if bytes.len() > 1 => Some(Address::Abstract(std::str::from_utf8(&bytes[1..]).ok()?.to_string())),
            b'/' => Some(Address::Path { socket: PathBuf::from(value), dir: None }),
            _ => None,
        }
    }

    fn socket_addr(&self) -> io::Result<SocketAddr> {
        match self {
            #[cfg(target_os = "linux")]
            Address::Abstract(name) => SocketAddr::from_abstract_name(name.as_bytes()),
            #[cfg(not(target_os = "linux"))]
            Address::Abstract(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "abstract Unix sockets only exist on Linux")),
            Address::Path { socket, .. } => SocketAddr::from_pathname(socket),
        }
    }

    /// Connects a stream to this address (the shim's side).
    pub fn connect(&self) -> io::Result<UnixStream> {
        UnixStream::connect_addr(&self.socket_addr()?)
    }
}

/// Which address [`ControlSocket::bind_with`] tries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// An abstract name (Linux only); a taken name is retried with a new one, 3 times in all.
    Abstract,
    /// `af-<pid>-<16 hex>.sock` in this folder, which must be ours, mode 0700, and leave the path
    /// within 100 bytes (`$XDG_RUNTIME_DIR` in 2.2.1).
    RuntimeDir(PathBuf),
    /// A new `af-XXXXXX` folder (0700) under this base with `k-<pid>.sock` in it (`/tmp` in 2.2.1).
    TempDir(PathBuf),
}

/// A listening control socket. Dropping it closes the listener and removes a socket file and the
/// folder made for it.
#[derive(Debug)]
pub struct ControlSocket {
    listener: UnixListener,
    address: Address,
}

impl ControlSocket {
    /// Binds in the order of 2.2.1: on Linux abstract name, `$XDG_RUNTIME_DIR` (when set and
    /// usable), `/tmp`; on macOS `$XDG_RUNTIME_DIR` (when set and usable), `/tmp`. The error is
    /// the last one when all fail (the caller then runs degraded).
    pub fn bind() -> io::Result<ControlSocket> {
        let mut order = Vec::new();
        #[cfg(target_os = "linux")]
        order.push(Placement::Abstract);
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            order.push(Placement::RuntimeDir(PathBuf::from(dir)));
        }
        order.push(Placement::TempDir(PathBuf::from("/tmp")));
        let mut last = io::Error::other("no placement tried");
        for placement in order {
            match Self::bind_with(&placement) {
                Ok(socket) => return Ok(socket),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Binds at one placement only.
    pub fn bind_with(placement: &Placement) -> io::Result<ControlSocket> {
        let pid = std::process::id();
        match placement {
            Placement::Abstract => {
                #[cfg(target_os = "linux")]
                {
                    let mut last = io::Error::other("unreachable");
                    for _ in 0..3 {
                        let name = format!("agentflagship/{pid}/{}", random_hex::<16>()?);
                        match UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?) {
                            Ok(listener) => return Ok(ControlSocket { listener, address: Address::Abstract(name) }),
                            Err(e) if e.raw_os_error() == Some(libc::EADDRINUSE) => last = e,
                            Err(e) => return Err(e),
                        }
                    }
                    Err(last)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err(io::Error::new(io::ErrorKind::Unsupported, "abstract Unix sockets only exist on Linux"))
                }
            }
            Placement::RuntimeDir(dir) => {
                let meta = fs::metadata(dir)?;
                if !meta.is_dir() || meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "runtime folder is not ours with mode 0700"));
                }
                let socket = dir.join(format!("af-{pid}-{}.sock", random_hex::<8>()?));
                Self::bind_file(socket, None)
            }
            Placement::TempDir(base) => {
                let made = nix::unistd::mkdtemp(&base.join("af-XXXXXX")).map_err(io::Error::from)?;
                if let Err(e) = fs::set_permissions(&made, fs::Permissions::from_mode(0o700)) {
                    let _ = fs::remove_dir(&made);
                    return Err(e);
                }
                let socket = made.join(format!("k-{pid}.sock"));
                let bound = Self::bind_file(socket, Some(made.clone()));
                if bound.is_err() {
                    let _ = fs::remove_dir(&made);
                }
                bound
            }
        }
    }

    fn bind_file(socket: PathBuf, dir: Option<PathBuf>) -> io::Result<ControlSocket> {
        if socket.as_os_str().len() > MAX_PATH {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "socket path too long"));
        }
        let listener = UnixListener::bind(&socket)?;
        if let Err(e) = fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&socket);
            return Err(e);
        }
        Ok(ControlSocket { listener, address: Address::Path { socket, dir } })
    }

    /// Removes the socket file and its temporary folder (if any). Idempotent.
    pub fn cleanup_files(&self) {
        if let Address::Path { socket, dir } = &self.address {
            let _ = fs::remove_file(socket);
            if let Some(dir) = dir {
                let _ = fs::remove_dir(dir);
            }
        }
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        self.cleanup_files();
    }
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: Pid) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(target_os = "macos")]
fn pid_alive(pid: Pid) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    if raw <= 0 {
        return false;
    }
    matches!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), None), Ok(()) | Err(nix::errno::Errno::EPERM))
}

/// Start-up clean-up of socket files left by kernels that no longer run (2.2.1): in `runtime_dir`
/// files `af-<pid>-*.sock`, under `temp_base` folders `af-*` holding `k-<pid>.sock`; only ours
/// (same uid) and only when that pid does not exist. Returns how many were removed.
pub fn clean_stale_sockets(runtime_dir: Option<&Path>, temp_base: &Path) -> usize {
    let me = nix::unistd::geteuid().as_raw();
    let mine = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.uid() == me);
    let mut removed = 0;
    if let Some(dir) = runtime_dir
        && let Ok(list) = fs::read_dir(dir)
    {
        for entry in list.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(pid) = name.strip_prefix("af-").and_then(|r| r.split('-').next()).and_then(|p| p.parse::<Pid>().ok()) else {
                continue;
            };
            if name.ends_with(".sock") && mine(&entry.path()) && !pid_alive(pid) && fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
    }
    if let Ok(list) = fs::read_dir(temp_base) {
        for entry in list.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("af-") || !mine(&path) || !path.is_dir() {
                continue;
            }
            let Ok(inner) = fs::read_dir(&path) else { continue };
            let sockets: Vec<_> = inner.flatten().collect();
            let stale = !sockets.is_empty()
                && sockets.iter().all(|s| {
                    let n = s.file_name().to_string_lossy().into_owned();
                    n.strip_prefix("k-")
                        .and_then(|r| r.strip_suffix(".sock"))
                        .and_then(|p| p.parse::<Pid>().ok())
                        .is_some_and(|p| !pid_alive(p))
                });
            if stale {
                for s in &sockets {
                    let _ = fs::remove_file(s.path());
                }
                if fs::remove_dir(&path).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

/// The other end of an accepted connection (`SO_PEERCRED` on Linux, `getpeereid` + `LOCAL_PEERPID`
/// on macOS): the process that called `connect` (K1v V11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    pub pid: Pid,
    pub uid: u32,
}

/// Reads the peer credentials of a connected Unix stream.
#[cfg(target_os = "linux")]
pub fn peer_credentials(stream: &impl AsFd) -> io::Result<Peer> {
    let cred = getsockopt(stream, PeerCredentials).map_err(io::Error::from)?;
    let pid = Pid::try_from(cred.pid()).map_err(|_| io::Error::other("negative peer pid"))?;
    Ok(Peer { pid, uid: cred.uid() })
}

/// Reads the peer credentials of a connected Unix stream on macOS (`getpeereid` + `LOCAL_PEERPID`).
#[cfg(target_os = "macos")]
pub fn peer_credentials(stream: &impl AsFd) -> io::Result<Peer> {
    use std::os::fd::AsRawFd;
    let fd = stream.as_fd().as_raw_fd();
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: `fd` is a valid open Unix stream socket borrowed for the duration of the call, and
    // `uid` and `gid` are writable out-parameters as `getpeereid(3)` documents.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut peer_pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `fd` is a valid open Unix stream socket, `peer_pid` is writable for `len` bytes, and
    // `SOL_LOCAL` / `LOCAL_PEERPID` fills a `pid_t` on Darwin.
    let r = unsafe { libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut peer_pid).cast(), &mut len) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    let pid = Pid::try_from(peer_pid).map_err(|_| io::Error::other("negative peer pid"))?;
    Ok(Peer { pid, uid })
}

/// The result of checking one `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Authenticated; the key is now used up.
    Accept { pid: Pid },
    /// The key is valid but its shim's pid is not known yet (the hello raced the spawn's return);
    /// check again shortly.
    NotYet,
    /// Refused; the reason is for the log and the `refused` answer. A refused attempt does not use
    /// up the key, so the real shim can still connect (design 7.2 D4).
    Refuse(String),
}

#[derive(Debug)]
struct Pending {
    key: ShimKey,
    pid: Option<Pid>,
    used: bool,
}

/// One-time shim keys and the authentication rules of 2.2.1:
///
/// 1. the `hello` carries a key the kernel issued;
/// 2. peer credentials show the kernel's own uid and exactly the pid of the shim the key was
///    issued for (and the `hello` names that pid too);
/// 3. a key is accepted once; later connections with it are refused.
#[derive(Debug)]
pub struct Gate {
    uid: u32,
    pending: Mutex<Vec<Pending>>,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    /// A gate that expects this process's effective uid on the other end.
    pub fn new() -> Self {
        Self::for_uid(nix::unistd::geteuid().as_raw())
    }

    pub fn for_uid(uid: u32) -> Self {
        Self { uid, pending: Mutex::new(Vec::new()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Pending>> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A fresh key for a shim about to be started (pass it in [`crate::common::SHIM_KEY_ENV`]).
    pub fn issue(&self) -> io::Result<ShimKey> {
        let key = ShimKey::generate()?;
        self.lock().push(Pending { key: key.clone(), pid: None, used: false });
        Ok(key)
    }

    /// Records the pid the shim with `key` was started as. `false` for an unknown key.
    pub fn bind_pid(&self, key: &ShimKey, pid: Pid) -> bool {
        let mut pending = self.lock();
        match pending.iter_mut().find(|p| p.key.matches(key)) {
            Some(p) => {
                p.pid = Some(pid);
                true
            }
            None => false,
        }
    }

    /// Forgets a key (the shim ended, or never authenticated in time).
    pub fn revoke(&self, key: &ShimKey) {
        self.lock().retain(|p| !p.key.matches(key));
    }

    /// Removes `key` from the gate and returns `true` if it was still unused when removed.
    ///
    /// `true` guarantees no shim ever authenticated with `key` (and none ever can, since the key
    /// is now gone). `false` means `key` was already accepted by [`Gate::check`] or was already
    /// revoked earlier.
    pub fn revoke_unused(&self, key: &ShimKey) -> bool {
        let mut pending = self.lock();
        if let Some(index) = pending.iter().position(|p| p.key.matches(key)) {
            let entry = pending.remove(index);
            !entry.used
        } else {
            false
        }
    }

    /// Checks one `hello { key, pid }` that arrived on a connection whose peer is `peer`.
    pub fn check(&self, key_hex: &str, hello_pid: Pid, peer: Peer) -> Verdict {
        let Some(key) = ShimKey::parse(key_hex) else {
            return Verdict::Refuse("malformed key".into());
        };
        let mut pending = self.lock();
        let Some(entry) = pending.iter_mut().find(|p| p.key.matches(&key)) else {
            return Verdict::Refuse("unknown key".into());
        };
        if entry.used {
            return Verdict::Refuse("key already used".into());
        }
        if peer.uid != self.uid {
            return Verdict::Refuse(format!("peer uid {} is not ours", peer.uid));
        }
        let Some(expected) = entry.pid else {
            return Verdict::NotYet;
        };
        if peer.pid != expected {
            return Verdict::Refuse(format!("connection from pid {}, the shim is pid {expected}", peer.pid));
        }
        if hello_pid != expected {
            return Verdict::Refuse(format!("hello names pid {hello_pid}, the shim is pid {expected}"));
        }
        entry.used = true;
        Verdict::Accept { pid: expected }
    }
}

/// Reads lines from a stream with a deadline, keeping partial input between calls.
#[derive(Debug)]
struct Lines {
    stream: UnixStream,
    buf: Vec<u8>,
    eof: bool,
}

impl Lines {
    fn new(stream: UnixStream) -> Self {
        Self { stream, buf: Vec::new(), eof: false }
    }

    /// The next line (with its newline). `Ok(None)` at end of file with nothing pending; `TimedOut`
    /// when `deadline` passes first (`None` waits forever).
    fn next(&mut self, deadline: Option<Instant>) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(at) = self.buf.iter().position(|&b| b == b'\n') {
                return Ok(Some(self.buf.drain(..=at).collect()));
            }
            if self.buf.len() >= MAX_MESSAGE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "control message too long"));
            }
            if self.eof {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "control message cut off"))
                };
            }
            let timeout = match deadline {
                None => None,
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "no control message in time"));
                    }
                    Some(left)
                }
            };
            self.stream.set_read_timeout(timeout.map(|t| t.max(Duration::from_millis(1))))?;
            let mut chunk = [0u8; 4096];
            match io::Read::read(&mut self.stream, &mut chunk) {
                Ok(0) => self.eof = true,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// An authenticated connection to one shim (blocking).
#[derive(Debug)]
pub struct ShimLink {
    pid: Pid,
    lines: Lines,
    cli_exit: Option<(Option<i32>, Option<i32>)>,
}

impl ShimLink {
    /// The shim's pid (checked with peer credentials).
    pub fn pid(&self) -> Pid {
        self.pid
    }

    /// The CLI's `(code, signal)` once the shim reported it.
    pub fn cli_exit(&self) -> Option<(Option<i32>, Option<i32>)> {
        self.cli_exit
    }

    pub fn send(&mut self, message: &KernelMessage) -> io::Result<()> {
        write_message(&mut self.lines.stream, message)
    }

    /// The next message from the shim. `Ok(None)` at end of file (the shim closed or died).
    /// `exited` reports are remembered in [`ShimLink::cli_exit`] and returned too.
    pub fn recv(&mut self, deadline: Option<Instant>) -> io::Result<Option<ShimMessage>> {
        let Some(line) = self.lines.next(deadline)? else { return Ok(None) };
        let message: ShimMessage = decode_line(&line)?;
        if let ShimMessage::Exited { code, signal } = message {
            self.cli_exit = Some((code, signal));
        }
        Ok(Some(message))
    }

    /// Sends a request and returns its answer, skipping (but remembering) an `exited` report that
    /// arrives first. End of file before the answer is `UnexpectedEof`.
    pub fn request(&mut self, message: &KernelMessage, limit: Duration) -> io::Result<ShimMessage> {
        self.send(message)?;
        let deadline = Instant::now() + limit;
        loop {
            match self.recv(Some(deadline))? {
                Some(ShimMessage::Exited { .. }) => continue,
                Some(answer) => return Ok(answer),
                None => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "shim closed the connection")),
            }
        }
    }

    /// Waits for the shim's `exited` report (or returns the one already seen). `Ok(None)` at end of
    /// file.
    pub fn wait_cli_exit(&mut self, deadline: Option<Instant>) -> io::Result<Option<(Option<i32>, Option<i32>)>> {
        while self.cli_exit.is_none() {
            if self.recv(deadline)?.is_none() {
                return Ok(None);
            }
        }
        Ok(self.cli_exit)
    }

    /// Ends the shim: sends `exit` and waits for `bye` (the shim first kills its subtree and waits
    /// up to [`crate::common::SHIM_DRAIN_LIMIT`] for it to empty, so give `limit` more than that).
    /// The result says whether the subtree was seen empty; when it was not, the tree is **not**
    /// confirmed dead (M1). End of file without `bye` is `UnexpectedEof`: the shim vanished, see
    /// [`crate::posix::sweep`].
    pub fn finish(mut self, limit: Duration) -> io::Result<ShimFinish> {
        match self.request(&KernelMessage::Exit, limit)? {
            ShimMessage::Bye { code, drained, remaining, .. } => Ok(ShimFinish { code, drained, remaining, cli_exit: self.cli_exit }),
            other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("expected bye, got {other:?}"))),
        }
    }

    /// Closes the connection (the shim treats this as the kernel's death: it kills its subtree).
    pub fn close(self) {
        let _ = self.lines.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// What a shim reported when it left after `exit` ([`ShimLink::finish`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShimFinish {
    /// The shim's exit code: the CLI's (128 + signal when a signal ended it).
    pub code: i32,
    /// The subtree was seen empty before the shim left. `false` means: not confirmed dead.
    pub drained: bool,
    /// Live members when the shim gave up waiting (0 when drained; at least 1 when the process
    /// table could not be read completely).
    pub remaining: u32,
    /// The CLI's `(code, signal)` as reported earlier, if it was.
    pub cli_exit: Option<(Option<i32>, Option<i32>)>,
}

/// Everything needed to start one shim ([`ControlServer::prepare_shim`]).
#[derive(Debug, Clone)]
pub struct ShimLaunch {
    /// The arguments for the kernel binary (`--contain-shim <pty|pipe> <token> -- <program> …`).
    pub args: Vec<std::ffi::OsString>,
    /// Variables to set on the shim's command: the address and the one-time key (the shim
    /// removes both before it starts the CLI) and the token.
    pub env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// The key, for [`Gate::bind_pid`] right after the spawn and [`Gate::revoke`] at the end.
    pub key: ShimKey,
}

#[derive(Default)]
struct Slots {
    ready: HashMap<Pid, ShimLink>,
    closed: bool,
}

struct Shared {
    gate: Gate,
    slots: Mutex<Slots>,
    arrived: Condvar,
    stop: AtomicBool,
    log: Mutex<Vec<String>>,
    in_flight: AtomicUsize,
}

impl Shared {
    fn note(&self, line: String) {
        let mut log = self.log.lock().unwrap_or_else(|p| p.into_inner());
        if log.len() < 1000 {
            log.push(line);
        }
    }
}

/// A blocking control server on std threads: one accept thread, one short-lived thread per
/// connection until it is authenticated or refused. Dropping it (or [`ControlServer::shut_down`])
/// stops accepting, closes the listener and every link nobody took.
pub struct ControlServer {
    socket: Arc<ControlSocket>,
    shared: Arc<Shared>,
    accept: Option<thread::JoinHandle<()>>,
}

impl ControlServer {
    /// Starts serving on `socket`.
    pub fn start(socket: ControlSocket) -> io::Result<ControlServer> {
        socket.listener.set_nonblocking(true)?;
        let socket = Arc::new(socket);
        let shared = Arc::new(Shared {
            gate: Gate::new(),
            slots: Mutex::new(Slots::default()),
            arrived: Condvar::new(),
            stop: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
        });
        let accept = {
            let (socket, shared) = (socket.clone(), shared.clone());
            thread::Builder::new().name("contain-control".into()).spawn(move || accept_loop(&socket, &shared))?
        };
        Ok(ControlServer { socket, shared, accept: Some(accept) })
    }

    pub fn address(&self) -> &Address {
        self.socket.address()
    }

    /// Removes the file socket and its temporary folder (if any), for static servers that live
    /// until process exit and never run `Drop` (e.g. macOS kernel shutdown).
    pub fn cleanup_socket_files(&self) {
        self.socket.cleanup_files();
    }

    /// The gate (issue a key before starting a shim, bind its pid right after).
    pub fn gate(&self) -> &Gate {
        &self.shared.gate
    }

    /// Issues a key and builds the command line and environment for a shim in front of
    /// `program args` ([`ShimStdio::Pipes`] for the process layer, [`ShimStdio::Terminal`] for a
    /// terminal). Order of use:
    ///
    /// 1. `let launch = server.prepare_shim(stdio, token, program, args)?;`
    /// 2. spawn `current_exe()` with `launch.args` and `launch.env` (pipes: also
    ///    `process_group(0)`); never `wait` on that child value until step 6;
    /// 3. `let shim = Pinned::group_leader(pid)?; server.gate().bind_pid(&launch.key, pid);`
    /// 4. `let mut link = server.wait_for(pid, SHIM_AUTH_LIMIT)?` — on error the start failed:
    ///    `shim.signal_group(Signal::Kill)`, revoke the key, reap;
    /// 5. use the pipes as usual; `link.wait_cli_exit(..)` gives the CLI's exit; `list` and
    ///    `kill-tree` through `link.request` confirm the tree;
    /// 6. `let end = link.finish(limit)?` (`end.drained == false` → not confirmed); `shim.reap()`;
    ///    revoke the key; now the child value may be waited on or dropped. If the link ends
    ///    without `bye` (the shim vanished), run [`crate::posix::sweep`].
    pub fn prepare_shim(
        &self,
        stdio: ShimStdio,
        token: Token,
        program: std::ffi::OsString,
        args: Vec<std::ffi::OsString>,
    ) -> io::Result<ShimLaunch> {
        let key = self.gate().issue()?;
        let line = ShimLine { stdio, token, program, args };
        let env = vec![
            (SHIM_ADDR_ENV.into(), self.address().to_env().into()),
            (SHIM_KEY_ENV.into(), key.to_hex().into()),
            (TOKEN_ENV.into(), token.to_hex().into()),
        ];
        Ok(ShimLaunch { args: line.to_args(), env, key })
    }

    /// Waits until the shim with `pid` has authenticated and returns its link. `TimedOut` after
    /// `limit` (2.2.1: 10 s, [`SHIM_AUTH_LIMIT`]); the caller then treats the start as failed and
    /// should [`Gate::revoke`] the key.
    pub fn wait_for(&self, pid: Pid, limit: Duration) -> io::Result<ShimLink> {
        let deadline = Instant::now() + limit;
        let mut slots = self.shared.slots.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(link) = slots.ready.remove(&pid) {
                return Ok(link);
            }
            if slots.closed {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "control server closed"));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the shim did not connect in time"));
            }
            slots = self.shared.arrived.wait_timeout(slots, left).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Handshakes running right now (for diagnostics and tests).
    pub fn handshakes_in_flight(&self) -> usize {
        self.shared.in_flight.load(Ordering::SeqCst)
    }

    /// Log lines about refused or broken connections since the last call (for the kernel log).
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.shared.log.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Stops accepting and drops every link nobody took.
    pub fn shut_down(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
        let mut slots = self.shared.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.closed = true;
        slots.ready.clear();
        self.shared.arrived.notify_all();
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shut_down();
    }
}

struct InFlightGuard(Arc<Shared>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(socket: &ControlSocket, shared: &Arc<Shared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        let mut fds = [PollFd::new(socket.listener.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(100u16)) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => continue,
            Err(e) => {
                shared.note(format!("control socket poll failed: {e}"));
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
        match socket.listener.accept() {
            Ok((stream, _)) => {
                // Check the other end before spending a thread on it (L1): another user's
                // connection is closed at once, and at most MAX_HANDSHAKES run at a time.
                let peer = match peer_credentials(&stream) {
                    Ok(peer) => peer,
                    Err(e) => {
                        shared.note(format!("control connection without credentials: {e}"));
                        continue;
                    }
                };
                if let Err(reason) = admit(peer, shared.gate.uid, shared.in_flight.load(Ordering::SeqCst)) {
                    shared.note(format!("control connection from pid {} uid {} closed: {reason}", peer.pid, peer.uid));
                    continue;
                }
                shared.in_flight.fetch_add(1, Ordering::SeqCst);
                let guard = InFlightGuard(shared.clone());
                let spawned = thread::Builder::new().name("contain-hello".into()).spawn(move || {
                    let _guard = guard;
                    handshake(stream, peer, &_guard.0);
                });
                // If spawn fails, the stream and guard drop with the closure: the shim sees end of
                // file and `in_flight` is decremented.
                let _ = spawned;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                // With no descriptor left (`EMFILE`) the connection stays in the queue and `poll` returns at once.
                shared.note(format!("control socket accept failed: {e}"));
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn refuse(mut stream: &UnixStream, reason: &str) {
    let _ = write_message(&mut stream, &KernelMessage::Refused { reason: reason.to_string() });
    let _ = stream.flush();
}

/// Handshakes running at the same time; more connections are closed at once (L1).
pub const MAX_HANDSHAKES: usize = 32;

/// Whether an accepted connection may start a handshake: the peer must be this user (checked with
/// peer credentials before anything is read) and fewer than [`MAX_HANDSHAKES`] may be in flight.
pub fn admit(peer: Peer, own_uid: u32, in_flight: usize) -> Result<(), String> {
    if peer.uid != own_uid {
        return Err(format!("peer uid {} is not ours", peer.uid));
    }
    if in_flight >= MAX_HANDSHAKES {
        return Err(format!("{in_flight} handshakes already in flight"));
    }
    Ok(())
}

fn handshake(stream: UnixStream, peer: Peer, shared: &Shared) {
    let deadline = Instant::now() + SHIM_AUTH_LIMIT;
    let _ = stream.set_nonblocking(false);
    let mut lines = Lines::new(stream);
    let hello = lines.next(Some(deadline)).and_then(|line| match line {
        Some(line) => decode_line::<ShimMessage>(&line),
        None => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed before hello")),
    });
    let (key, pid) = match hello {
        Ok(ShimMessage::Hello { key, pid, version }) if version == PROTOCOL_VERSION => (key, pid),
        Ok(ShimMessage::Hello { version, .. }) => {
            shared.note(format!("control connection from pid {}: protocol version {version}, expected {PROTOCOL_VERSION}", peer.pid));
            refuse(&lines.stream, &format!("protocol version {version} is not {PROTOCOL_VERSION}"));
            return;
        }
        Ok(other) => {
            shared.note(format!("control connection from pid {}: expected hello, got {other:?}", peer.pid));
            refuse(&lines.stream, "expected hello");
            return;
        }
        Err(e) => {
            shared.note(format!("control connection from pid {}: {e}", peer.pid));
            return;
        }
    };
    loop {
        match shared.gate.check(&key, pid, peer) {
            Verdict::Accept { pid } => {
                if write_message(&mut lines.stream, &KernelMessage::Go).is_err() {
                    shared.note(format!("shim {pid} closed before go"));
                    return;
                }
                let mut slots = shared.slots.lock().unwrap_or_else(|p| p.into_inner());
                if !slots.closed {
                    slots.ready.insert(pid, ShimLink { pid, lines, cli_exit: None });
                    shared.arrived.notify_all();
                }
                return;
            }
            Verdict::NotYet if Instant::now() < deadline && !shared.stop.load(Ordering::SeqCst) => {
                thread::sleep(Duration::from_millis(10));
            }
            Verdict::NotYet => {
                shared.note(format!("control connection from pid {}: its shim was never registered", peer.pid));
                refuse(&lines.stream, "not registered in time");
                return;
            }
            Verdict::Refuse(reason) => {
                shared.note(format!("control connection from pid {} refused: {reason}", peer.pid));
                refuse(&lines.stream, &reason);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_accepts_a_key_once_and_only_from_the_shims_pid_and_our_uid() {
        let gate = Gate::for_uid(1000);
        let key = gate.issue().unwrap();
        let hex = key.to_hex();
        let shim = Peer { pid: 50, uid: 1000 };
        assert_eq!(gate.check(&hex, 50, shim), Verdict::NotYet, "pid not bound yet");
        assert!(gate.bind_pid(&key, 50));
        assert!(matches!(gate.check(&hex, 51, Peer { pid: 51, uid: 1000 }), Verdict::Refuse(_)), "wrong peer pid");
        assert!(matches!(gate.check(&hex, 50, Peer { pid: 51, uid: 1000 }), Verdict::Refuse(_)), "hello lies about the pid");
        assert!(matches!(gate.check(&hex, 50, Peer { pid: 50, uid: 0 }), Verdict::Refuse(_)), "other uid");
        assert!(matches!(gate.check(&ShimKey::generate().unwrap().to_hex(), 50, shim), Verdict::Refuse(_)), "unknown key");
        assert!(matches!(gate.check("zz", 50, shim), Verdict::Refuse(_)), "malformed key");
        assert_eq!(gate.check(&hex, 50, shim), Verdict::Accept { pid: 50 }, "refusals did not use the key up");
        assert!(matches!(gate.check(&hex, 50, shim), Verdict::Refuse(r) if r.contains("already used")));
        gate.revoke(&key);
        assert!(matches!(gate.check(&hex, 50, shim), Verdict::Refuse(r) if r.contains("unknown")));
    }

    #[test]
    fn revoke_unused_reports_whether_the_key_was_never_accepted() {
        let gate = Gate::for_uid(1000);
        let unused = gate.issue().unwrap();
        assert!(gate.revoke_unused(&unused));
        assert!(!gate.revoke_unused(&unused), "second revoke sees the key already gone");

        let used = gate.issue().unwrap();
        assert!(gate.bind_pid(&used, 77));
        assert_eq!(gate.check(&used.to_hex(), 77, Peer { pid: 77, uid: 1000 }), Verdict::Accept { pid: 77 });
        assert!(!gate.revoke_unused(&used), "already accepted key is not unused");
        assert!(matches!(gate.check(&used.to_hex(), 77, Peer { pid: 77, uid: 1000 }), Verdict::Refuse(r) if r.contains("unknown")));
    }

    #[test]
    fn another_user_or_too_many_handshakes_are_not_admitted() {
        let ours = Peer { pid: 9, uid: 1000 };
        assert_eq!(admit(ours, 1000, 0), Ok(()));
        assert!(admit(Peer { pid: 9, uid: 0 }, 1000, 0).is_err(), "root is another user here");
        assert!(admit(Peer { pid: 9, uid: 1001 }, 1000, 0).is_err());
        assert!(admit(ours, 1000, MAX_HANDSHAKES).is_err());
        assert_eq!(admit(ours, 1000, MAX_HANDSHAKES - 1), Ok(()));
    }

    #[test]
    fn addresses_round_trip_through_the_environment_value() {
        let a = Address::Abstract("agentflagship/1/ab".into());
        assert_eq!(a.to_env(), "@agentflagship/1/ab");
        assert_eq!(Address::from_env(OsStr::new("@agentflagship/1/ab")), Some(a));
        assert_eq!(
            Address::from_env(OsStr::new("/run/user/1/af.sock")),
            Some(Address::Path { socket: "/run/user/1/af.sock".into(), dir: None })
        );
        assert_eq!(Address::from_env(OsStr::new("relative")), None);
        assert_eq!(Address::from_env(OsStr::new("@")), None);
    }
}
