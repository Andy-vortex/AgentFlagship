//! The kernel side of the Linux shim's control connection (design `stage1-process-containment.md`
//! 2.2.1): address placements, stale socket clean-up, and the blocking server's handshake with a
//! client in this process.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::BufReader;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use contain::common::protocol::{KernelMessage, ShimMessage, read_message, write_message};
use contain::linux::control::{Address, ControlServer, ControlSocket, Placement, clean_stale_sockets, peer_credentials};

const LIMIT: Duration = Duration::from_secs(10);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-ctl-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_default_placement_is_an_abstract_name_within_60_bytes() {
    let socket = ControlSocket::bind().unwrap();
    let Address::Abstract(name) = socket.address() else { panic!("{:?}", socket.address()) };
    assert!(name.starts_with(&format!("agentflagship/{}/", std::process::id())));
    assert!(name.len() < 60, "{} bytes with the NUL", name.len() + 1);
    let env = socket.address().to_env();
    assert_eq!(Address::from_env(env.as_ref()).as_ref(), Some(socket.address()));
    let client = socket.address().connect().unwrap();
    let (server_side, _) = socket.listener().accept().unwrap();
    let peer = peer_credentials(&server_side).unwrap();
    assert_eq!(peer.pid, std::process::id());
    drop(client);
}

#[test]
fn a_runtime_folder_must_be_ours_with_mode_0700_and_the_socket_gets_0600() {
    let dir = scratch("xdg");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(ControlSocket::bind_with(&Placement::RuntimeDir(dir.clone())).is_err(), "0755 is refused");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = ControlSocket::bind_with(&Placement::RuntimeDir(dir.clone())).unwrap();
    let Address::Path { socket: path, dir: made } = socket.address().clone() else { panic!() };
    assert!(made.is_none());
    assert_eq!(path.parent().unwrap(), dir);
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("af-{}-", std::process::id())) && name.ends_with(".sock"), "{name}");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    socket.address().connect().expect("connectable");
    drop(socket);
    assert!(!path.exists(), "removed on drop");

    let long = dir.join("x".repeat(90));
    fs::create_dir_all(&long).unwrap();
    fs::set_permissions(&long, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ControlSocket::bind_with(&Placement::RuntimeDir(long)).is_err(), "over 100 bytes is refused");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_temp_placement_makes_its_own_0700_folder_and_removes_it() {
    let base = scratch("tmp");
    let socket = ControlSocket::bind_with(&Placement::TempDir(base.clone())).unwrap();
    let Address::Path { socket: path, dir: Some(made) } = socket.address().clone() else { panic!() };
    assert_eq!(made.parent().unwrap(), base);
    assert!(made.file_name().unwrap().to_string_lossy().starts_with("af-"));
    assert_eq!(fs::metadata(&made).unwrap().mode() & 0o777, 0o700);
    assert_eq!(path, made.join(format!("k-{}.sock", std::process::id())));
    drop(socket);
    assert!(!made.exists());
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn stale_sockets_of_dead_kernels_are_removed_and_live_ones_kept() {
    let runtime = scratch("stale-xdg");
    let base = scratch("stale-tmp");
    let dead = 99_999_999u32; // above pid_max, never a live process
    let me = std::process::id();
    fs::write(runtime.join(format!("af-{dead}-00.sock")), "").unwrap();
    fs::write(runtime.join(format!("af-{me}-00.sock")), "").unwrap();
    fs::write(runtime.join("unrelated.sock"), "").unwrap();
    fs::create_dir(base.join("af-old111")).unwrap();
    fs::write(base.join("af-old111").join(format!("k-{dead}.sock")), "").unwrap();
    fs::create_dir(base.join("af-live22")).unwrap();
    fs::write(base.join("af-live22").join(format!("k-{me}.sock")), "").unwrap();

    assert_eq!(clean_stale_sockets(Some(&runtime), &base), 2);
    assert!(!runtime.join(format!("af-{dead}-00.sock")).exists());
    assert!(runtime.join(format!("af-{me}-00.sock")).exists());
    assert!(runtime.join("unrelated.sock").exists());
    assert!(!base.join("af-old111").exists());
    assert!(base.join("af-live22").exists());
    fs::remove_dir_all(&runtime).unwrap();
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn the_server_hands_an_authenticated_link_to_its_waiter() {
    let server = ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap();
    let key = server.gate().issue().unwrap();
    let me = std::process::id();
    // A client in this process: SO_PEERCRED shows our pid, so bind the key to it.
    assert!(server.gate().bind_pid(&key, me));
    let mut client = server.address().connect().unwrap();
    write_message(&mut client, &ShimMessage::Hello { key: key.to_hex(), pid: me }).unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let go: Option<KernelMessage> = read_message(&mut reader).unwrap();
    assert_eq!(go, Some(KernelMessage::Go));

    let mut link = server.wait_for(me, LIMIT).unwrap();
    write_message(&mut client, &ShimMessage::Exited { code: Some(0), signal: None }).unwrap();
    // A request: the client answers after the exit report, which the link remembers.
    let answer = std::thread::spawn(move || {
        let request: Option<KernelMessage> = read_message(&mut reader).unwrap();
        assert_eq!(request, Some(KernelMessage::List));
        write_message(&mut client, &ShimMessage::Members { members: vec![], complete: true }).unwrap();
        client
    });
    let got = link.request(&KernelMessage::List, LIMIT).unwrap();
    assert_eq!(got, ShimMessage::Members { members: vec![], complete: true });
    assert_eq!(link.cli_exit(), Some((Some(0), None)));
    let client = answer.join().unwrap();
    drop(client);
    assert_eq!(link.recv(Some(Instant::now() + LIMIT)).unwrap(), None, "end of file once the client is gone");

    // Nobody connects for another shim: the wait times out.
    let err = server.wait_for(4_000_000, Duration::from_millis(200)).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
}
