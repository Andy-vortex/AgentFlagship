//! K1v V4 (design `stage1-process-containment.md` 9.1): what node's `spawn({detached: true})`
//! does to containment.
//!
//! Windows: node runs inside a kill-on-close Job (started suspended, assigned, resumed); it
//! starts a plain child and a `detached: true` child (both `windowsHide: true`). Are both in the
//! Job, and does `TerminateJobObject` end them? Also: a process inside the Job that asks for
//! `CREATE_BREAKAWAY_FROM_JOB` (this example re-run with `--breakaway-child`). Only when the `CI`
//! environment variable is set (a GitHub runner, never the developer's desktop): a grandchild with
//! a real new console window through `cmd /c start /min`.
//!
//! POSIX: node starts a `detached: true` child; is its session id its own pid (libuv `setsid`)?
//! Is there a `setsid` command (the fallback of V4)? macOS: can `KERN_PROCARGS2` read the token
//! from the environment of that node child (node is signed with the hardened runtime)?
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

const SCRIPT: &str = r#"
const { spawn } = require('child_process');
const keep = ['-e', 'setInterval(() => {}, 1000)'];
const plain = spawn(process.execPath, keep, { stdio: 'ignore', windowsHide: true });
const detached = spawn(process.execPath, keep, { stdio: 'ignore', detached: true, windowsHide: true });
detached.unref();
const out = { node: process.pid, plain: plain.pid, detached: detached.pid };
if (process.env.K1V_NEW_CONSOLE === '1') {
  const c = spawn('cmd.exe', ['/d /c start "" /min ping -n 30 127.0.0.1'], { windowsVerbatimArguments: true, windowsHide: true, stdio: 'ignore' });
  out.startCmd = c.pid;
}
console.log(JSON.stringify(out));
setInterval(() => {}, 1000);
"#;

fn pids_from(line: &str) -> Vec<(String, u32)> {
    line.trim()
        .trim_matches(['{', '}'])
        .split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once(':')?;
            Some((k.trim_matches('"').to_string(), v.trim().parse().ok()?))
        })
        .collect()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--breakaway-child") {
        platform::breakaway_child();
        return;
    }
    platform::run();
}

#[cfg(windows)]
#[path = "../tests/support/win.rs"]
mod win;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::time::Duration;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    pub fn breakaway_child() {
        let r = Command::new("cmd.exe")
            .raw_arg("/d /c exit 0")
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
        match r {
            Ok(mut c) => {
                let _ = c.wait();
                println!("breakaway: CreateProcess succeeded (escaped the job?)");
            }
            Err(e) => println!("breakaway: CreateProcess failed: os error {:?} ({e})", e.raw_os_error()),
        }
    }

    fn in_job(job: &win::Job, child: std::process::Child) -> std::process::Child {
        job.assign(child.as_raw_handle()).expect("assign the suspended child");
        win::resume_only_thread(child.id()).expect("resume");
        child
    }

    pub fn run() {
        let new_console = std::env::var_os("CI").is_some();
        println!("V4 windows: new-console case {}", if new_console { "enabled (CI)" } else { "skipped (not on CI)" });
        let job = win::Job::kill_on_close().unwrap();
        let mut node = Command::new("node");
        node.arg("-e")
            .arg(SCRIPT)
            .env("K1V_NEW_CONSOLE", if new_console { "1" } else { "0" })
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let mut node = in_job(&job, node.spawn().expect("spawn node"));
        let mut line = String::new();
        BufReader::new(node.stdout.take().unwrap()).read_line(&mut line).unwrap();
        println!("V4 node reported: {}", line.trim());
        std::thread::sleep(Duration::from_secs(2));

        let mut handles = Vec::new();
        for (name, pid) in pids_from(&line) {
            match win::open_process(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION) {
                Ok(h) => {
                    println!("V4 {name} pid {pid}: IsProcessInJob(J) = {:?}", job.contains(h.as_raw_handle()));
                    handles.push((name, h));
                }
                Err(e) => println!("V4 {name} pid {pid}: OpenProcess failed: {e}"),
            }
        }
        println!("V4 job members: {:?}", win::names(&job.pids().unwrap()));

        let probe = Command::new(std::env::current_exe().unwrap())
            .arg("--breakaway-child")
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let probe = in_job(&job, probe);
        let out = probe.wait_with_output().unwrap();
        println!("V4 inside the job: {}", String::from_utf8_lossy(&out.stdout).trim());

        job.terminate(1).unwrap();
        for (name, h) in &handles {
            println!("V4 after TerminateJobObject: {name} ended = {}", win::wait(h.as_raw_handle(), 10_000));
        }
        let _ = node.wait();
        println!("V4 ActiveProcesses after terminate: {}", job.accounting().unwrap().ActiveProcesses);
    }
}

#[cfg(unix)]
mod platform {
    use super::*;

    pub fn breakaway_child() {}

    fn getsid(pid: libc::pid_t) -> String {
        // SAFETY: plain calls.
        let (sid, pgid) = unsafe { (libc::getsid(pid), libc::getpgid(pid)) };
        if sid == -1 { format!("getsid error: {}", std::io::Error::last_os_error()) } else { format!("sid {sid} pgid {pgid}") }
    }

    pub fn run() {
        let setsid_cmd = Command::new("sh").args(["-c", "command -v setsid || echo none"]).output().unwrap();
        println!("V4 `setsid` command: {}", String::from_utf8_lossy(&setsid_cmd.stdout).trim());
        // SAFETY: plain call.
        println!("V4 this process: pid {} {}", std::process::id(), getsid(unsafe { libc::getpid() }));

        let mut node = Command::new("node")
            .arg("-e")
            .arg(SCRIPT)
            .env("AGENT_OFFICE_CONTAIN_TOKEN", "k1v-v4-token")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn node");
        let mut line = String::new();
        BufReader::new(node.stdout.take().unwrap()).read_line(&mut line).unwrap();
        println!("V4 node reported: {}", line.trim());
        let pids = pids_from(&line);
        for (name, pid) in &pids {
            println!("V4 {name} pid {pid}: {}", getsid(*pid as libc::pid_t));
        }
        #[cfg(target_os = "macos")]
        for (name, pid) in &pids {
            println!("V9 KERN_PROCARGS2 of node {name} (hardened runtime): {}", macos::token_seen(*pid as libc::pid_t));
        }
        for (_, pid) in pids.iter().rev() {
            // SAFETY: these are the pids node just reported for its own children and itself, all
            // still running (they loop forever) and therefore not reused.
            unsafe { libc::kill(*pid as libc::pid_t, libc::SIGKILL) };
        }
        let _ = node.wait();
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::mem::size_of;

    /// Whether `KERN_PROCARGS2` of `pid` can be read and contains the token.
    pub fn token_seen(pid: libc::pid_t) -> String {
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let mut argmax: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>();
        // SAFETY: valid buffers for a read-only sysctl.
        unsafe { libc::sysctl(mib.as_mut_ptr(), 2, (&raw mut argmax).cast(), &mut len, std::ptr::null_mut(), 0) };
        let mut buf = vec![0u8; argmax as usize];
        let mut len = buf.len();
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: `buf` is writable for `len` bytes.
        let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
        if r != 0 {
            return format!("error {}", std::io::Error::last_os_error());
        }
        let found =
            buf[..len].windows(b"AGENT_OFFICE_CONTAIN_TOKEN=k1v-v4-token".len()).any(|w| w == b"AGENT_OFFICE_CONTAIN_TOKEN=k1v-v4-token");
        format!("read {len} bytes, token found: {found}")
    }
}
