//! The kernel side of the Linux shim's control connection (design `stage1-process-containment.md`
//! 2.2.1): address placements, stale socket clean-up, and the blocking server's handshake with a
//! client in this process.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::BufReader;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use contain::common::protocol::{KernelMessage, PROTOCOL_VERSION, ShimMessage, read_message, write_message};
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
    write_message(&mut client, &ShimMessage::Hello { key: key.to_hex(), pid: me, version: PROTOCOL_VERSION }).unwrap();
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

#[test]
fn idle_connections_beyond_the_handshake_limit_are_closed_and_the_server_recovers() {
    use contain::linux::control::MAX_HANDSHAKES;
    use std::io::Read;
    let server = ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap();
    // Connections that never say hello each hold one handshake.
    let idle: Vec<_> = (0..MAX_HANDSHAKES).map(|_| server.address().connect().unwrap()).collect();
    let deadline = Instant::now() + LIMIT;
    while server.handshakes_in_flight() < MAX_HANDSHAKES {
        assert!(Instant::now() < deadline, "only {} handshakes started", server.handshakes_in_flight());
        std::thread::sleep(Duration::from_millis(10));
    }
    // One more is closed at once: end of file, long before the 10 s handshake limit.
    let mut extra = server.address().connect().unwrap();
    extra.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut byte = [0u8; 1];
    assert_eq!(extra.read(&mut byte).unwrap(), 0, "closed without a handshake");
    assert!(server.take_log().iter().any(|l| l.contains("handshakes already in flight")));

    drop(idle);
    let deadline = Instant::now() + LIMIT;
    while server.handshakes_in_flight() > 0 {
        assert!(Instant::now() < deadline, "{} handshakes still running", server.handshakes_in_flight());
        std::thread::sleep(Duration::from_millis(10));
    }
    let key = server.gate().issue().unwrap();
    let me = std::process::id();
    server.gate().bind_pid(&key, me);
    let mut client = server.address().connect().unwrap();
    write_message(&mut client, &ShimMessage::Hello { key: key.to_hex(), pid: me, version: PROTOCOL_VERSION }).unwrap();
    let go: Option<KernelMessage> = read_message(&mut BufReader::new(&client)).unwrap();
    assert_eq!(go, Some(KernelMessage::Go), "a real shim gets in once the idle ones are gone");
}
