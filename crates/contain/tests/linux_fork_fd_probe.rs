//! TEMPORARY probe (removed before the fix lands): shows that a child made with a bare `fork()`
//! keeps a copy of a close-on-exec listening socket another thread opened, so closing the
//! listener in the parent does not free its abstract name while that child lives.
#![cfg(target_os = "linux")]
#![allow(clippy::undocumented_unsafe_blocks)]

use std::fs;
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

#[test]
fn a_forked_child_keeps_a_cloexec_listener_alive() {
    let name = format!("agentflagship/probe/{}", std::process::id());
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::fstat(listener.as_raw_fd(), &mut st) }, 0);
    let flags = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_GETFD) };
    let mut pipe = [0i32; 2];
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    let child = unsafe { libc::fork() };
    if child == 0 {
        unsafe {
            libc::close(pipe[1]);
            let mut b = 0u8;
            libc::read(pipe[0], (&raw mut b).cast(), 1);
            libc::_exit(0);
        }
    }
    unsafe { libc::close(pipe[0]) };
    drop(listener);
    let rebind = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap());
    let wanted = format!("socket:[{}]", st.st_ino);
    let held: Vec<String> = fs::read_dir(format!("/proc/{child}/fd"))
        .unwrap()
        .flatten()
        .filter_map(|e| fs::read_link(e.path()).ok().map(|l| format!("{} -> {}", e.file_name().to_string_lossy(), l.display())))
        .collect();
    eprintln!("PROBE listener FD_CLOEXEC={} inode {wanted}", flags & libc::FD_CLOEXEC != 0);
    eprintln!("PROBE rebind while the forked child lives: {:?}", rebind.as_ref().map(|_| ()).map_err(|e| e.to_string()));
    eprintln!("PROBE child {child} /proc fds: {held:?}");
    let child_holds_it = held.iter().any(|l| l.ends_with(&wanted));
    drop(rebind);
    unsafe { libc::close(pipe[1]) };
    let mut status = 0;
    unsafe { libc::waitpid(child, &mut status, 0) };
    let after = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap());
    eprintln!("PROBE rebind after the child exited: {:?}", after.as_ref().map(|_| ()).map_err(|e| e.to_string()));
    assert!(child_holds_it, "the forked child holds the listener");
    after.expect("free once the child is gone");
}
