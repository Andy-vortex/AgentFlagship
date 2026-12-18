//! K1v V11 (design `stage1-process-containment.md` 9.1, 2.2.1): a Linux abstract-namespace Unix
//! stream socket, and `SO_PEERCRED` on the accepted connection.
//!
//! - The peer pid is the pid of the process that called `connect` (the forked child), the uid is
//!   ours; a grandchild or the listener itself connecting shows its own pid, so "not the shim we
//!   started" is detectable.
//! - Binding a taken abstract name fails with `EADDRINUSE` (2.2.1 retries with a new name); the
//!   name is released when the listener closes; std's sockets are close-on-exec.
#![cfg(target_os = "linux")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{self, Read, Write};
use std::mem::{offset_of, zeroed};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

/// Serialises, within this file only, the tests that `fork()` and the test that asserts a closed
/// listener frees its name. A bare `fork()` (no exec) copies every descriptor the process has at
/// that moment, close-on-exec or not, including a listener another test thread just bound; while
/// that forked child lives, closing the listener in the parent does not free the name. The forking
/// tests hold this until every process they forked has been reaped.
static FORK_OR_RELEASE: Mutex<()> = Mutex::new(());

fn fork_or_release() -> MutexGuard<'static, ()> {
    FORK_OR_RELEASE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `agentflagship/<pid>/<16 random bytes in hex>` (2.2.1).
fn fresh_name() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("agentflagship/{}/{hex}", std::process::id())
}

fn listen(name: &str) -> io::Result<UnixListener> {
    UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)
}

/// A raw `sockaddr_un` for the abstract `name`, built before `fork` so the child only makes syscalls.
fn raw_addr(name: &str) -> (libc::sockaddr_un, libc::socklen_t) {
    // SAFETY: an all-zero sockaddr_un is valid.
    let mut addr: libc::sockaddr_un = unsafe { zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in addr.sun_path[1..].iter_mut().zip(name.bytes()) {
        *slot = byte as libc::c_char;
    }
    let len = offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len();
    (addr, len as libc::socklen_t)
}

/// Only async-signal-safe syscalls: connect, send one byte, wait for the peer to close, exit.
fn connect_and_hold(addr: &libc::sockaddr_un, len: libc::socklen_t) -> ! {
    // SAFETY: plain syscalls on a fresh descriptor with a fully initialised address; `_exit`
    // never returns and runs no destructors (we are in a forked child).
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 || libc::connect(fd, (addr as *const libc::sockaddr_un).cast(), len) != 0 {
            libc::_exit(10);
        }
        let byte = b'h';
        libc::write(fd, (&raw const byte).cast(), 1);
        let mut sink = 0u8;
        libc::read(fd, (&raw mut sink).cast(), 1);
        libc::_exit(0)
    }
}

fn fork() -> libc::pid_t {
    // SAFETY: the child branch only calls async-signal-safe functions and `_exit`s.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork: {}", io::Error::last_os_error());
    pid
}

fn reap(pid: libc::pid_t) -> i32 {
    let mut status = 0;
    // SAFETY: `status` outlives the call; `pid` is our child.
    unsafe { libc::waitpid(pid, &mut status, 0) };
    status
}

/// Accepts one connection within 10 s and reads its first byte.
fn accept_one(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let start = Instant::now();
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                let mut byte = [0u8; 1];
                stream.read_exact(&mut byte).unwrap();
                return stream;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
}

fn peer(stream: &UnixStream) -> (libc::pid_t, libc::uid_t) {
    let cred = getsockopt(stream, PeerCredentials).expect("SO_PEERCRED");
    (cred.pid(), cred.uid())
}

#[test]
fn so_peercred_reports_the_connecting_child_and_our_uid() {
    let _serial = fork_or_release();
    let name = fresh_name();
    // The leading NUL plus the name stay within the 60 bytes of 2.2.1.
    assert!(name.len() < 60, "abstract name of {} bytes", name.len() + 1);
    let listener = listen(&name).expect("bind an abstract name");
    let (addr, len) = raw_addr(&name);

    let child = fork();
    if child == 0 {
        connect_and_hold(&addr, len);
    }
    let stream = accept_one(&listener);
    let (pid, uid) = peer(&stream);
    // SAFETY: getuid cannot fail.
    let me = unsafe { libc::getuid() };
    eprintln!("V11 child: forked pid {child}, SO_PEERCRED pid {pid} uid {uid} (our uid {me})");
    assert_eq!(pid, child);
    assert_eq!(uid, me);
    drop(stream);
    let status = reap(child);
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "child status {status:#x}");
}

#[test]
fn a_grandchild_or_the_listener_itself_shows_a_different_pid() {
    let _serial = fork_or_release();
    let name = fresh_name();
    let listener = listen(&name).unwrap();
    let (addr, len) = raw_addr(&name);

    // Child forks a grandchild that connects; the child waits for it.
    let child = fork();
    if child == 0 {
        // SAFETY: still only async-signal-safe calls in the forked child.
        unsafe {
            let grandchild = libc::fork();
            if grandchild == 0 {
                connect_and_hold(&addr, len);
            }
            let mut status = 0;
            libc::waitpid(grandchild, &mut status, 0);
            libc::_exit(if grandchild > 0 { 0 } else { 11 });
        }
    }
    let stream = accept_one(&listener);
    let (pid, _) = peer(&stream);
    eprintln!("V11 grandchild: forked child {child}, SO_PEERCRED pid {pid}");
    assert_ne!(pid, child, "a connection from a descendant is not the child we started");
    assert!(pid > 0);
    drop(stream);
    reap(child);

    // The listener's own process connecting (e.g. a thread of the kernel).
    let own = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
    (&own).write_all(b"h").unwrap();
    let stream = accept_one(&listener);
    assert_eq!(peer(&stream).0, std::process::id() as libc::pid_t);
}

#[test]
fn a_taken_abstract_name_is_refused_and_freed_when_the_listener_closes() {
    // No forked child of another test may hold a copy of `first` while it is closed.
    let _serial = fork_or_release();
    let name = fresh_name();
    let first = listen(&name).unwrap();
    let second = listen(&name).unwrap_err();
    eprintln!("V11 second bind of the same abstract name: {second}");
    assert_eq!(second.raw_os_error(), Some(libc::EADDRINUSE));
    drop(first);
    listen(&name).expect("the name is free again once the listener is closed");
}

#[test]
fn std_unix_sockets_are_close_on_exec() {
    let name = fresh_name();
    let listener = listen(&name).unwrap();
    let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
    for fd in [listener.as_raw_fd(), stream.as_raw_fd()] {
        // SAFETY: F_GETFD on a descriptor we own.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0, "fd {fd} flags {flags}");
    }
}
