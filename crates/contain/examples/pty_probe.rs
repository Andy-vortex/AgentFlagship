//! K1v V2 and V12 (design `stage1-process-containment.md` 9.1): a minimal pseudoterminal host
//! that starts a program the way the kernel's `pty.rs` does through portable-pty 0.9.0 (Windows:
//! ConPTY with the same flags, answering conhost's first cursor query; Linux: `openpty`, then
//! `setsid` + `TIOCSCTTY` + default signal dispositions in the child), optionally through
//! `proto_shim`, runs a few scripted steps against it and prints what came back.
//!
//! ```text
//! pty_probe [--shim <proto_shim args before -->] [--cols N] [--rows N] [--cwd DIR]
//!           [--unset NAME] [--unset-prefix PREFIX] [--set K=V] [--step STEP]... [--timeout-ms N]
//!           [--raw-out FILE] -- <program> [args...]
//! STEP: wait:TEXT | sleep:MS | send:TEXT (\r \n \x03 understood) | ctrlc | resize:COLSxROWS
//! ```
//!
//! On Windows the program (or the shim) is put into a kill-on-close Job right after it starts, as
//! 2.1 describes; at the end the Job's leftover members are listed and the Job is terminated, so
//! nothing the probe started outlives it. No window is ever created: everything runs on the
//! pseudoconsole.
#![deny(clippy::undocumented_unsafe_blocks)]
#![cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "../tests/support/win.rs"]
mod win;

#[derive(Default)]
struct Opts {
    shim: Option<Vec<String>>,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    unset: Vec<String>,
    unset_prefix: Vec<String>,
    set: Vec<(String, String)>,
    steps: Vec<String>,
    timeout: Duration,
    raw_out: Option<String>,
    #[cfg_attr(not(windows), allow(dead_code))]
    conpty_flags: Option<u32>,
    #[cfg_attr(not(windows), allow(dead_code))]
    reset_ctrl: bool,
    program: Vec<String>,
}

fn parse() -> Opts {
    let mut o = Opts { cols: 120, rows: 30, timeout: Duration::from_secs(30), ..Default::default() };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--shim" => o.shim = Some(val().split_whitespace().map(String::from).collect()),
            "--cols" => o.cols = val().parse().unwrap(),
            "--rows" => o.rows = val().parse().unwrap(),
            "--cwd" => o.cwd = Some(val()),
            "--unset" => o.unset.push(val()),
            "--unset-prefix" => o.unset_prefix.push(val()),
            "--set" => {
                let kv = val();
                let (k, v) = kv.split_once('=').expect("--set K=V");
                o.set.push((k.into(), v.into()));
            }
            "--step" => o.steps.push(val()),
            "--timeout-ms" => o.timeout = Duration::from_millis(val().parse().unwrap()),
            "--raw-out" => o.raw_out = Some(val()),
            "--reset-ctrl" => o.reset_ctrl = true,
            "--conpty-flags" => o.conpty_flags = Some(val().parse().unwrap()),
            "--" => {
                o.program = it.by_ref().collect();
                break;
            }
            other => panic!("unknown argument {other}"),
        }
    }
    assert!(!o.program.is_empty(), "missing -- <program>");
    o
}

fn unescape(s: &str) -> Vec<u8> {
    s.replace("\\r", "\r").replace("\\n", "\n").replace("\\x03", "\x03").into_bytes()
}

/// The full child environment: ours, minus the removed names, plus the `--set` values.
fn child_env(o: &Opts) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            !o.unset.iter().any(|u| u.eq_ignore_ascii_case(k)) && !o.unset_prefix.iter().any(|p| up.starts_with(&p.to_ascii_uppercase()))
        })
        .collect();
    for (k, v) in &o.set {
        env.retain(|(ek, _)| !ek.eq_ignore_ascii_case(k));
        env.push((k.clone(), v.clone()));
    }
    env
}

/// The command line actually started: the program, or the shim in front of it.
fn argv(o: &Opts) -> Vec<String> {
    match &o.shim {
        None => o.program.clone(),
        Some(shim_args) => {
            let exe = std::env::current_exe().unwrap();
            let shim = exe.with_file_name(format!("proto_shim{}", std::env::consts::EXE_SUFFIX));
            let mut v = vec![shim.to_string_lossy().into_owned()];
            v.extend(shim_args.iter().cloned());
            v.push("--".into());
            v.extend(o.program.iter().cloned());
            v
        }
    }
}

type Screen = Arc<Mutex<Vec<u8>>>;

/// Removes CSI / OSC / two-byte escape sequences so the stand-in's `@@` lines can be found.
fn strip_ansi(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.peek() == Some(&'\\')) {
                        if c == '\x1b' {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn escaped(bytes: &[u8]) -> String {
    let mut out = String::new();
    for ch in String::from_utf8_lossy(bytes).chars() {
        match ch {
            '\x1b' => out.push_str("\\e"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn wait_for(screen: &Screen, text: &str, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if strip_ansi(&screen.lock().unwrap()).contains(text) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// What a platform host offers to the step runner.
trait Host {
    fn write(&mut self, bytes: &[u8]);
    fn resize(&mut self, cols: u16, rows: u16);
}

fn run_steps(o: &Opts, screen: &Screen, host: &mut dyn Host) {
    for step in &o.steps {
        let (kind, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
        let note = match kind {
            "wait" => format!("found={}", wait_for(screen, arg, o.timeout)),
            "sleep" => {
                std::thread::sleep(Duration::from_millis(arg.parse().unwrap()));
                String::new()
            }
            "send" => {
                host.write(&unescape(arg));
                String::new()
            }
            "ctrlc" => {
                host.write(b"\x03");
                String::new()
            }
            // Ctrl+C as a win32-input-mode key down + key up (VK_C, scan 0x2E, char 3, LEFT_CTRL).
            "w32ctrlc" => {
                host.write(b"\x1b[67;46;3;1;8;1_\x1b[67;46;3;0;8;1_");
                String::new()
            }
            "resize" => {
                let (c, r) = arg.split_once('x').expect("resize:COLSxROWS");
                host.resize(c.parse().unwrap(), r.parse().unwrap());
                String::new()
            }
            other => panic!("unknown step {other}"),
        };
        println!("[probe] step {step} {note}");
    }
}

fn report(o: &Opts, screen: &Screen, exit: &str) {
    let bytes = screen.lock().unwrap().clone();
    if let Some(path) = &o.raw_out {
        std::fs::write(path, &bytes).unwrap();
    }
    println!("[probe] exit: {exit}");
    println!("[probe] stand-in reports:");
    for line in strip_ansi(&bytes).split(['\r', '\n']) {
        if let Some(i) = line.find("@@") {
            println!("    {}", &line[i + 2..]);
        }
    }
    let has_sgr = bytes.windows(2).any(|w| w == b"\x1b[") && String::from_utf8_lossy(&bytes).contains('m');
    println!("[probe] output bytes: {}, contains CSI sequences: {has_sgr}", bytes.len());
    let text = escaped(&bytes);
    let cut: String = text.chars().take(12_000).collect();
    println!("[probe] transcript (escaped, first 12000 chars):\n{cut}\n[probe] end of transcript");
}

fn main() {
    let o = parse();
    println!("[probe] argv: {:?}", argv(&o));
    platform::run(&o);
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;

    struct WinHost<'a> {
        pty: &'a win::ConPty,
        input: std::io::PipeWriter,
    }

    impl Host for WinHost<'_> {
        fn write(&mut self, bytes: &[u8]) {
            let _ = self.input.write_all(bytes).and_then(|()| self.input.flush());
        }
        fn resize(&mut self, cols: u16, rows: u16) {
            println!("[probe] ResizePseudoConsole -> {:?}", self.pty.resize(cols as i16, rows as i16));
        }
    }

    fn quote(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_string();
        }
        format!("\"{}\"", arg.replace('"', "\\\""))
    }

    pub fn run(o: &Opts) {
        if o.reset_ctrl {
            // SAFETY: documented use: a null routine with FALSE restores normal Ctrl+C processing,
            // which children inherit.
            let ok = unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0) };
            println!("[probe] SetConsoleCtrlHandler(NULL, FALSE) -> {ok}");
        }
        let mut pty = match o.conpty_flags {
            Some(flags) => win::ConPty::with_flags(o.cols as i16, o.rows as i16, flags),
            None => win::ConPty::new(o.cols as i16, o.rows as i16),
        }
        .expect("CreatePseudoConsole");
        let screen: Screen = Arc::default();
        let mut out = pty.output.take().unwrap();
        let mut answer = pty.input.as_ref().unwrap().try_clone().unwrap();
        let sink = screen.clone();
        let reader = std::thread::spawn(move || {
            let mut answered = false;
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut all = sink.lock().unwrap();
                all.extend_from_slice(&buf[..n]);
                if !answered && all.windows(4).any(|w| w == b"\x1b[6n") {
                    answered = true;
                    let _ = answer.write_all(b"\x1b[1;1R").and_then(|()| answer.flush());
                }
            }
        });

        let cmdline = argv(o).iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
        let env = child_env(o);
        let cwd = o.cwd.as_ref().map(std::path::PathBuf::from);
        let child = pty.spawn(&cmdline, cwd.as_deref(), Some(&env)).expect("spawn on the pseudoconsole");
        let job = win::Job::kill_on_close().unwrap();
        let assigned = job.assign(child.process.as_raw_handle());
        println!("[probe] pid {} assign -> {assigned:?}, IsProcessInJob(J) = {:?}", child.pid, job.contains(child.process.as_raw_handle()));

        let mut host = WinHost { pty: &pty, input: pty.input.as_ref().unwrap().try_clone().unwrap() };
        run_steps(o, &screen, &mut host);
        drop(host);
        let exited = win::wait(child.process.as_raw_handle(), o.timeout.as_millis() as u32);
        let exit = if exited {
            format!("code {}", win::exit_code(child.process.as_raw_handle()).unwrap())
        } else {
            "timed out (still running)".to_string()
        };
        let left = job.pids().unwrap_or_default();
        println!("[probe] job members left after the top process: {:?}", win::names(&left));
        job.terminate(1).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        pty.close();
        drop(pty);
        reader.join().unwrap();
        report(o, &screen, &exit);
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};

    struct UnixHost {
        master: File,
    }

    impl Host for UnixHost {
        fn write(&mut self, bytes: &[u8]) {
            let _ = self.master.write_all(bytes);
        }
        fn resize(&mut self, cols: u16, rows: u16) {
            let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
            // SAFETY: TIOCSWINSZ reads a winsize from the pointer, which outlives the call.
            let r = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &ws) };
            println!("[probe] TIOCSWINSZ {cols}x{rows} -> {r}");
        }
    }

    pub fn run(o: &Opts) {
        let (mut master, mut slave) = (-1, -1);
        let ws = libc::winsize { ws_row: o.rows, ws_col: o.cols, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: the out-pointers are valid; a null name and termios are allowed.
        let r = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &ws) };
        assert_eq!(r, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: openpty returned two new descriptors that nothing else owns.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        // SAFETY: F_SETFD on a descriptor we own; keeps the master out of the child.
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };

        let args = argv(o);
        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..]).env_clear().envs(child_env(o));
        if let Some(cwd) = &o.cwd {
            cmd.current_dir(cwd);
        }
        cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        // SAFETY: only async-signal-safe calls between fork and exec, as portable-pty 0.9.0 does
        // (`unix.rs` spawn_command).
        unsafe {
            cmd.pre_exec(|| {
                for sig in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGALRM] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                let empty: libc::sigset_t = std::mem::zeroed();
                libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().expect("spawn on the pty");
        drop(cmd);
        drop(slave);
        println!("[probe] pid {}", child.id());

        let screen: Screen = Arc::default();
        let mut reader_file = File::from(master.try_clone().unwrap());
        let sink = screen.clone();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            // Ends with EIO once no process holds the slave side any more.
            while let Ok(n) = reader_file.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });

        let mut host = UnixHost { master: File::from(master) };
        run_steps(o, &screen, &mut host);
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if start.elapsed() > o.timeout {
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let exit = match status {
            Some(s) => match (s.code(), s.signal()) {
                (Some(c), _) => format!("code {c}"),
                (_, Some(sig)) => format!("killed by signal {sig}"),
                _ => format!("{s:?}"),
            },
            None => {
                // Still running and unreaped: its pid is still the group and session id.
                // SAFETY: the unreaped child pins the pgid.
                unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                child.wait().unwrap();
                "timed out (killed its group)".to_string()
            }
        };
        drop(host);
        // A descendant that still holds the slave side would keep the reader blocked; do not wait forever.
        let start = Instant::now();
        while !reader.is_finished() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
        }
        report(o, &screen, &exit);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn run(_: &super::Opts) {
        println!("[probe] not applicable on this platform: the shim exists only on Windows and Linux (design 2.0)");
    }
}
