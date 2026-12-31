//! The Linux containment shim end to end (design `stage1-process-containment.md` 2.2, 2.2.1, 7.2
//! D3 and D4, 7.3), with the kernel side played by `contain::linux::control::ControlServer`.
//!
//! The shim runs as a separate process: this test binary re-executed with
//! `--exact shim_entry`, where the `shim_entry` test hands its arguments to
//! `contain::shim_unix::divert` and exits with the shim's code. The same entry also plays the
//! impostor of D4. Without the role variables `shim_entry` does nothing.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::protocol::{KernelMessage, PROTOCOL_VERSION, ShimMessage, TreeSignal, read_message, write_message};
use contain::common::{SHIM_ADDR_ENV, SHIM_KEY_ENV, ShimArgs, ShimKey, ShimMode, TOKEN_ENV, Token};
use contain::linux::control::{Address, ControlServer, ControlSocket, Placement};

const ROLE_SHIM: &str = "CONTAIN_TEST_SHIM_ARGV";
const ROLE_IMPOSTOR: &str = "CONTAIN_TEST_IMPOSTOR";
const LIMIT: Duration = Duration::from_secs(10);

/// Role entry: runs the shim or the impostor when this binary was re-executed for that.
#[test]
fn shim_entry() {
    if let Some(argv) = std::env::var_os(ROLE_SHIM) {
        let argv: Vec<String> = serde_json::from_str(argv.to_str().unwrap()).unwrap();
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        let code = contain::shim_unix::divert(&argv).expect("a shim command line");
        std::process::exit(code);
    }
    if let Some(spec) = std::env::var_os(ROLE_IMPOSTOR) {
        // "<address>|<key>|<pid to claim>": connect, say hello, print the answer, exit 0.
        let spec = spec.into_string().unwrap();
        let mut parts = spec.splitn(3, '|');
        let address = Address::from_env(parts.next().unwrap().as_ref()).unwrap();
        let key = parts.next().unwrap().to_string();
        let pid: u32 = parts.next().unwrap().parse().unwrap();
        let mut stream = address.connect().unwrap();
        write_message(&mut stream, &ShimMessage::Hello { key, pid, version: PROTOCOL_VERSION }).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let answer: Option<KernelMessage> = read_message(&mut BufReader::new(&stream)).unwrap_or(None);
        println!("IMPOSTOR-ANSWER {}", serde_json::to_string(&answer).unwrap());
        std::process::exit(0);
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("contain-shim-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The shim command line for `sh -c <script>`.
fn shim_argv(token: Token, script: &str) -> String {
    let args = ShimArgs { mode: ShimMode::Pty, token, program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] };
    let list: Vec<String> = args.to_args().into_iter().map(|a| a.into_string().unwrap()).collect();
    serde_json::to_string(&list).unwrap()
}

/// Starts the shim (optionally behind `sleep <delay>`; `exec` keeps the pid) with `address`/`key`.
fn start_shim(token: Token, script: &str, address: &str, key: &str, out: &Path, delay_s: u32) -> Child {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = if delay_s == 0 {
        Command::new(&exe)
    } else {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", &format!("sleep {delay_s}; exec \"$0\" \"$@\""), exe.to_str().unwrap()]);
        c
    };
    cmd.args(["--exact", "shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, shim_argv(token, script))
        .env(SHIM_ADDR_ENV, address)
        .env(SHIM_KEY_ENV, key)
        .env("OUT", out)
        .env_remove(TOKEN_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd.spawn().unwrap()
}

fn wait_with_limit(child: &mut Child, limit: Duration) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "process {} did not exit within {limit:?}", child.id());
        thread::sleep(Duration::from_millis(20));
    }
}

fn stderr_of(child: &mut Child) -> String {
    let mut text = String::new();
    if let Some(err) = child.stderr.take() {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    text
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

/// `/proc/<pid>/stat` gone, or the process is a zombie.
fn dead(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat[stat.rfind(')').unwrap() + 1..].trim_start().starts_with('Z'),
        Err(_) => true,
    }
}

fn ppid_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')')? + 1..].split_whitespace().nth(1)?.parse().ok()
}

fn read_pid(file: &Path) -> u32 {
    assert!(until(LIMIT, || fs::read_to_string(file).is_ok_and(|t| t.ends_with('\n'))), "{} written", file.display());
    fs::read_to_string(file).unwrap().trim().parse().unwrap()
}

fn server() -> ControlServer {
    ControlServer::start(ControlSocket::bind_with(&Placement::Abstract).unwrap()).unwrap()
}

#[test]
fn the_cli_runs_after_go_without_the_shim_variables_and_with_default_signals() {
    let out = scratch("env");
    let server = server();
    let key = server.gate().issue().unwrap();
    let token = Token::generate().unwrap();
    let script = r#"grep '^SigIgn' /proc/$$/status > "$OUT/sigign"; env > "$OUT/env"; exit 3"#;
    let mut shim = start_shim(token, script, &server.address().to_env(), &key.to_hex(), &out, 0);
    assert!(server.gate().bind_pid(&key, shim.id()));
    let mut link = server.wait_for(shim.id(), LIMIT).expect("the shim authenticates");
    assert_eq!(link.pid(), shim.id());
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(3), None)));

    // 2.2 (K1v): none of HUP(1) INT(2) QUIT(3) TERM(15) is ignored in the CLI.
    let sigign = fs::read_to_string(out.join("sigign")).unwrap();
    let mask = u64::from_str_radix(sigign.split_whitespace().nth(1).unwrap(), 16).unwrap();
    assert_eq!(mask & ((1 << 0) | (1 << 1) | (1 << 2) | (1 << 14)), 0, "CLI {sigign}");
    // 2.0.1: no control variables, but the token.
    let env = fs::read_to_string(out.join("env")).unwrap();
    assert!(!env.contains(SHIM_ADDR_ENV) && !env.contains(SHIM_KEY_ENV), "{env}");
    assert!(env.lines().any(|l| l == token.env_entry()), "{env}");

    assert_eq!(
        link.request(&KernelMessage::Exit, LIMIT).unwrap(),
        ShimMessage::Bye { code: 3, drained: true, remaining: 0, unseen: false }
    );
    assert_eq!(wait_with_limit(&mut shim, LIMIT).code(), Some(3), "the shim leaves with the CLI's code");
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn a_setsid_orphan_is_adopted_by_the_shim_listed_and_killed() {
    let out = scratch("tree");
    let server = server();
    let key = server.gate().issue().unwrap();
    // The CLI starts a setsid grandchild and exits; the grandchild's parent is then gone.
    let script =
        r#"setsid sh -c 'echo $$ > "$OUT/gc.tmp"; mv "$OUT/gc.tmp" "$OUT/gc"; trap "" HUP TERM; exec sleep 300' & sleep 0.3; exit 0"#;
    let mut shim = start_shim(Token::generate().unwrap(), script, &server.address().to_env(), &key.to_hex(), &out, 0);
    server.gate().bind_pid(&key, shim.id());
    let mut link = server.wait_for(shim.id(), LIMIT).unwrap();
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    let gc = read_pid(&out.join("gc"));
    assert!(until(LIMIT, || ppid_of(gc) == Some(shim.id())), "the orphan's parent is the shim (subreaper): {:?}", ppid_of(gc));

    let ShimMessage::Members { members, complete } = link.request(&KernelMessage::List, LIMIT).unwrap() else { panic!("members") };
    assert!(complete);
    assert!(members.iter().any(|m| m.pid == gc), "{members:?} lists {gc}");

    // Pause and resume reach it too, then the forced step kills it.
    assert!(matches!(
        link.request(&KernelMessage::Signal { signal: TreeSignal::Pause }, LIMIT).unwrap(),
        ShimMessage::Signalled { signalled: 1.., failed: 0 }
    ));
    link.request(&KernelMessage::Signal { signal: TreeSignal::Resume }, LIMIT).unwrap();
    assert!(matches!(link.request(&KernelMessage::KillTree, LIMIT).unwrap(), ShimMessage::Signalled { signalled: 1.., failed: 0 }));
    assert!(until(LIMIT, || dead(gc)), "the setsid grandchild is dead");
    assert!(
        until(
            LIMIT,
            || matches!(link.request(&KernelMessage::List, LIMIT), Ok(ShimMessage::Members { ref members, complete: true }) if members.is_empty())
        ),
        "the subtree is empty"
    );
    assert_eq!(
        link.request(&KernelMessage::Exit, LIMIT).unwrap(),
        ShimMessage::Bye { code: 0, drained: true, remaining: 0, unseen: false }
    );
    assert_eq!(wait_with_limit(&mut shim, LIMIT).code(), Some(0));
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn end_of_file_on_the_connection_kills_the_subtree_and_exits_137() {
    let out = scratch("eof");
    let server = server();
    let key = server.gate().issue().unwrap();
    let script = r#"setsid sh -c 'echo $$ > "$OUT/gc.tmp"; mv "$OUT/gc.tmp" "$OUT/gc"; exec sleep 300' & echo $$ > "$OUT/cli.tmp"; mv "$OUT/cli.tmp" "$OUT/cli"; trap "" HUP TERM INT; sleep 300"#;
    let mut shim = start_shim(Token::generate().unwrap(), script, &server.address().to_env(), &key.to_hex(), &out, 0);
    server.gate().bind_pid(&key, shim.id());
    let link = server.wait_for(shim.id(), LIMIT).unwrap();
    let (gc, cli) = (read_pid(&out.join("gc")), read_pid(&out.join("cli")));
    assert!(!dead(gc) && !dead(cli));

    link.close(); // what the shim sees when the kernel dies
    assert_eq!(wait_with_limit(&mut shim, LIMIT).code(), Some(137));
    assert!(until(LIMIT, || dead(gc) && dead(cli)), "CLI {cli} and setsid grandchild {gc} are dead");
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn d3_no_kernel_at_the_address_means_exit_125_and_no_cli() {
    let out = scratch("d3-addr");
    let key = ShimKey::generate().unwrap();
    let nowhere = format!("@agentflagship/0/{}", Token::generate().unwrap());
    let mut shim = start_shim(Token::generate().unwrap(), r#"touch "$OUT/started""#, &nowhere, &key.to_hex(), &out, 0);
    let status = wait_with_limit(&mut shim, Duration::from_secs(20));
    let err = stderr_of(&mut shim);
    assert_eq!(status.code(), Some(125), "{err}");
    assert!(err.contains("not starting the program"), "a line for the terminal: {err}");
    assert!(!out.join("started").exists(), "the CLI was never started");
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn d3_a_kernel_that_never_says_go_means_exit_125_and_no_cli() {
    let out = scratch("d3-go");
    let socket = ControlSocket::bind_with(&Placement::Abstract).unwrap();
    let key = ShimKey::generate().unwrap();
    let mut shim = start_shim(Token::generate().unwrap(), r#"touch "$OUT/started""#, &socket.address().to_env(), &key.to_hex(), &out, 0);
    // Accept and read the hello, then stay silent.
    let (stream, _) = socket.listener().accept().unwrap();
    let hello: Option<ShimMessage> = read_message(&mut BufReader::new(&stream)).unwrap();
    assert_eq!(hello, Some(ShimMessage::Hello { key: key.to_hex(), pid: shim.id(), version: PROTOCOL_VERSION }));
    let status = wait_with_limit(&mut shim, Duration::from_secs(20));
    assert_eq!(status.code(), Some(125), "{}", stderr_of(&mut shim));
    assert!(!out.join("started").exists());
    drop(stream);
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn d3_an_unknown_key_is_refused_and_the_cli_never_starts() {
    let out = scratch("d3-key");
    let server = server();
    let stranger = ShimKey::generate().unwrap();
    let mut shim =
        start_shim(Token::generate().unwrap(), r#"touch "$OUT/started""#, &server.address().to_env(), &stranger.to_hex(), &out, 0);
    let status = wait_with_limit(&mut shim, LIMIT);
    let err = stderr_of(&mut shim);
    assert_eq!(status.code(), Some(125), "{err}");
    assert!(err.contains("refused"), "{err}");
    assert!(!out.join("started").exists());
    assert!(server.take_log().iter().any(|l| l.contains("unknown key")));
    fs::remove_dir_all(&out).unwrap();
}

fn impostor(address: &str, key: &str, claim_pid: u32) -> String {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_IMPOSTOR, format!("{address}|{key}|{claim_pid}"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "impostor: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.lines().find_map(|l| l.strip_prefix("IMPOSTOR-ANSWER ").map(str::to_string)).unwrap_or_else(|| panic!("no answer in {text}"))
}

#[test]
fn d4_an_impostor_with_the_right_key_is_refused_and_the_real_shim_still_gets_in() {
    let out = scratch("d4");
    let server = server();
    let key = server.gate().issue().unwrap();
    let address = server.address().to_env();
    // The real shim connects only after 3 s (`sleep 3; exec`, same pid), so the impostor is first.
    let mut shim = start_shim(Token::generate().unwrap(), r#"touch "$OUT/started""#, &address, &key.to_hex(), &out, 3);
    server.gate().bind_pid(&key, shim.id());

    // Right key, even claiming the shim's pid: SO_PEERCRED shows the impostor's own pid.
    let answer = impostor(&address, &key.to_hex(), shim.id());
    assert!(answer.contains("refused") && answer.contains("connection from pid"), "{answer}");
    assert!(!out.join("started").exists());

    let mut link = server.wait_for(shim.id(), LIMIT).expect("the real shim still authenticates");
    assert_eq!(link.wait_cli_exit(Some(Instant::now() + LIMIT)).unwrap(), Some((Some(0), None)));
    assert!(out.join("started").exists());

    // Once used, the key is refused to anyone.
    let again = impostor(&address, &key.to_hex(), shim.id());
    assert!(again.contains("already used"), "{again}");
    assert!(server.take_log().iter().filter(|l| l.contains("refused")).count() >= 2);

    link.request(&KernelMessage::Exit, LIMIT).unwrap();
    assert_eq!(wait_with_limit(&mut shim, LIMIT).code(), Some(0));
    fs::remove_dir_all(&out).unwrap();
}

#[test]
fn a_bad_command_line_or_missing_variables_end_with_125() {
    let argv: Vec<OsString> = vec!["--contain-shim".into(), "pty".into()];
    assert_eq!(contain::shim_unix::divert(&argv), Some(125));
    assert_eq!(contain::shim_unix::divert(&["--other".into()]), None);
    // Missing address and key: refused before anything else happens (no subreaper, no fork).
    let out = scratch("novars");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "shim_entry", "--nocapture", "--test-threads=1", "--quiet"])
        .env(ROLE_SHIM, shim_argv(Token::generate().unwrap(), r#"touch "$OUT/started""#))
        .env_remove(SHIM_ADDR_ENV)
        .env_remove(SHIM_KEY_ENV)
        .env("OUT", &out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut shim = cmd.spawn().unwrap();
    assert_eq!(wait_with_limit(&mut shim, LIMIT).code(), Some(125));
    assert!(!out.join("started").exists());
    fs::remove_dir_all(&out).unwrap();
}
