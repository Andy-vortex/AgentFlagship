//! The Windows containment shim (`contain::shim_windows`, design 2.0, 2.0.1, 2.1), Windows only.
//!
//! The shim is not a binary of its own (it is the kernel started with `--contain-shim`), so this
//! test binary plays the kernel binary: started with [`SHIM_ARGV`] set, its `shim_entry` test hands
//! the argument list to `shim_windows::divert` and exits with the result. The "kernel" side starts
//! it on a pseudoconsole exactly like portable-pty does (`support::win::ConPty`) and puts it into a
//! fresh kill-on-close Job, as K4 will.
//!
//! The stand-in CLI is node (never a real CLI). Nothing opens a window: the shim and the CLI run on
//! the pseudoconsole, which has none.
#![cfg(windows)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod support;

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use contain::common::{CONTROL_ENV_KEYS, SHIM_SETUP_FAILED, ShimArgs, ShimMode, TOKEN_ENV, Token};
use contain::shim_windows;
use contain::windows::{CREATE_NO_WINDOW, CREATE_SUSPENDED, Job, Process};
use support::win::ConPty;

/// Set on the shim process: the JSON array of its arguments (after the program name).
const SHIM_ARGV: &str = "CONTAIN_TEST_SHIM_ARGV";
const LIMIT: Duration = Duration::from_secs(30);

/// Not a test of its own: the body of the shim process. Does nothing in a normal test run.
#[test]
fn shim_entry() {
    let Some(spec) = std::env::var_os(SHIM_ARGV) else { return };
    let argv: Vec<String> = serde_json::from_str(spec.to_str().expect("utf-8 argv")).expect("argv json");
    let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
    let code = shim_windows::divert(&argv).unwrap_or(99);
    std::process::exit(code);
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("contain-shim-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    done()
}

/// A shim started on its own pseudoconsole, the way K4 starts it.
struct Shim {
    pty: ConPty,
    reader: Option<thread::JoinHandle<Vec<u8>>>,
    process: Process,
    token: Token,
}

impl Shim {
    /// Starts the shim for `node <args…>`, with the shim-only variables set in its environment
    /// (the shim must keep them from the CLI).
    fn start(node_args: &[&str]) -> Shim {
        let token = Token::generate().unwrap();
        let args = ShimArgs { mode: ShimMode::Pty, token, program: "node".into(), args: node_args.iter().map(OsString::from).collect() };
        let argv: Vec<String> = args.to_args().into_iter().map(|a| a.into_string().unwrap()).collect();
        let mut env: Vec<(String, String)> = std::env::vars().filter(|(k, _)| !k.eq_ignore_ascii_case(TOKEN_ENV)).collect();
        env.push((SHIM_ARGV.into(), serde_json::to_string(&argv).unwrap()));
        for key in CONTROL_ENV_KEYS {
            env.push((key.into(), "must-not-reach-the-cli".into()));
        }
        let exe = std::env::current_exe().unwrap();
        let mut pty = ConPty::new(200, 30).expect("CreatePseudoConsole");
        let reader = Some(support::win::drain_answering_dsr(&mut pty));
        let child = pty
            .spawn(&format!("\"{}\" shim_entry --exact --nocapture --test-threads=1", exe.display()), None, Some(&env))
            .expect("start the shim on the pseudoconsole");
        let process = Process::from_raw_pinned(child.process.as_raw_handle(), child.pid).expect("pin the shim");
        Shim { pty, reader, process, token }
    }

    fn type_keys(&mut self, bytes: &[u8]) {
        let input = self.pty.input.as_mut().unwrap();
        input.write_all(bytes).and_then(|()| input.flush()).unwrap();
    }

    /// Waits for the shim to exit and returns its exit code with everything it printed.
    fn finish(mut self) -> (u32, String) {
        let exited = self.process.wait(LIMIT);
        if !exited {
            let _ = self.process.terminate(1);
        }
        self.pty.close();
        let output = String::from_utf8_lossy(&self.reader.take().unwrap().join().unwrap()).into_owned();
        assert!(exited, "the shim did not exit in time; output:\n{output}");
        (self.process.exit_code().unwrap().unwrap(), output)
    }
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// The stand-in CLI: writes what it sees to `argv[1]`, then exits 7 when a line arrives on stdin.
const REPORT_AND_WAIT: &str = "const fs=require('fs');\
    fs.writeFileSync(process.argv[1],JSON.stringify({pid:process.pid,tty:!!(process.stdin.isTTY&&process.stdout.isTTY),\
    token:process.env.AGENT_OFFICE_CONTAIN_TOKEN||null,addr:process.env.AGENT_OFFICE_SHIM_ADDR||null,\
    key:process.env.AGENT_OFFICE_SHIM_KEY||null,argv:process.argv.slice(2)}));\
    process.stdin.on('data',()=>process.exit(7));";

#[test]
fn the_shim_starts_the_cli_inside_its_job_and_hands_back_its_exit_code() {
    let scratch = Scratch::new("run");
    let report = scratch.0.join("report.json");
    let report_arg = report.to_str().unwrap();
    let tricky = ["a b", "q\"x", "", "--contain-shim", "back\\slash\\"];
    let mut node_args = vec!["-e", REPORT_AND_WAIT, report_arg];
    node_args.extend(tricky);
    let mut shim = Shim::start(&node_args);
    let job = Job::new().unwrap();
    job.assign(&shim.process).expect("put the shim into its Job");

    assert!(until(LIMIT, || report.exists() && fs::read_to_string(&report).is_ok_and(|s| s.ends_with('}'))), "the CLI reported");
    let seen = read_json(&report);
    let cli_pid = seen["pid"].as_u64().unwrap() as u32;
    assert!(job.process_ids().unwrap().contains(&cli_pid), "the CLI is in the shim's Job");
    assert_eq!(seen["tty"], true, "the CLI's stdin and stdout are the pseudoconsole");
    assert_eq!(seen["token"], shim.token.to_hex(), "the token reaches the CLI");
    assert_eq!(seen["addr"], serde_json::Value::Null, "AGENT_OFFICE_SHIM_ADDR is removed");
    assert_eq!(seen["key"], serde_json::Value::Null, "AGENT_OFFICE_SHIM_KEY is removed");
    assert_eq!(seen["argv"], serde_json::json!(tricky), "arguments pass through unchanged");

    shim.type_keys(b"go\r");
    let (code, output) = shim.finish();
    assert_eq!(code, 7, "the shim exits with the CLI's code; output:\n{output}");
    assert!(job.wait_empty(LIMIT).unwrap(), "nothing is left in the Job");
}

/// Design 2.1 as revised by K1v (V2, V12): the shim clears an inherited "ignore Ctrl+C" flag so the
/// CLI gets Ctrl+C, and survives it itself. This test process sets that flag on itself first, so
/// the shim inherits it whatever the environment does (it is inherited on the desktop and on the
/// CI runner anyway).
#[test]
fn ctrl_c_reaches_the_cli_and_the_shim_survives_it() {
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: documented use: a null routine with TRUE sets this process's "ignore Ctrl+C" flag.
    // It only changes how this test process reacts to Ctrl+C, which no test relies on.
    assert_ne!(unsafe { SetConsoleCtrlHandler(None, TRUE) }, 0);

    let scratch = Scratch::new("ctrlc");
    let ready = scratch.0.join("ready");
    let got = scratch.0.join("sigint");
    let script = "const fs=require('fs');\
        process.on('SIGINT',()=>{fs.writeFileSync(process.argv[2],'1');process.exit(130);});\
        fs.writeFileSync(process.argv[1],'1');setInterval(()=>{},1000);";
    let mut shim = Shim::start(&["-e", script, ready.to_str().unwrap(), got.to_str().unwrap()]);
    let job = Job::new().unwrap();
    job.assign(&shim.process).unwrap();
    assert!(until(LIMIT, || ready.exists()), "the CLI is up");

    shim.type_keys(b"\x03");
    let (code, output) = shim.finish();
    assert!(got.exists(), "the CLI's SIGINT handler ran; output:\n{output}");
    assert_eq!(code, 130, "the shim survived Ctrl+C and passed the CLI's code on; output:\n{output}");
    assert!(job.wait_empty(LIMIT).unwrap());
}

/// The shim is born inside the Job of whoever started it (here: this test process's Job on the
/// desktop or the CI runner, or none). It must not take that for its own Job: without the
/// kernel's assignment it gives up after 10 s with 125 and never starts the CLI.
#[test]
fn without_its_own_job_the_shim_never_starts_the_cli() {
    let scratch = Scratch::new("nojob");
    let marker = scratch.0.join("cli-ran");
    let shim = Shim::start(&["-e", "require('fs').writeFileSync(process.argv[1],'1')", marker.to_str().unwrap()]);
    let (code, output) = shim.finish();
    assert_eq!(code as i32, SHIM_SETUP_FAILED, "output:\n{output}");
    assert!(output.contains("not in its containment Job"), "the shim says why; output:\n{output}");
    assert!(!marker.exists(), "the CLI never ran");
}

/// A kill-on-close Job the shim shares with another process is not its own either.
#[test]
fn a_shared_job_is_not_the_shims_own() {
    let scratch = Scratch::new("shared");
    let marker = scratch.0.join("cli-ran");
    let shim = Shim::start(&["-e", "require('fs').writeFileSync(process.argv[1],'1')", marker.to_str().unwrap()]);
    let mut other = Command::new("ping.exe")
        .args(["-n", "60", "127.0.0.1"])
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let job = Job::new().unwrap();
    job.assign(&Process::from_raw_pinned(other.as_raw_handle(), other.id()).unwrap()).unwrap();
    job.assign(&shim.process).unwrap();
    let (code, output) = shim.finish();
    assert_eq!(code as i32, SHIM_SETUP_FAILED, "output:\n{output}");
    assert!(!marker.exists(), "the CLI never ran");
    drop(job);
    other.wait().unwrap();
}

#[test]
fn other_command_lines_are_not_the_shims_and_bad_ones_fail_fast() {
    assert_eq!(shim_windows::divert(&[]), None);
    assert_eq!(shim_windows::divert(&[OsString::from("--mcp-stdio")]), None);
    let bad: Vec<OsString> = ["--contain-shim", "pty", "not-a-token", "--", "node"].iter().map(OsString::from).collect();
    let start = Instant::now();
    assert_eq!(shim_windows::divert(&bad), Some(SHIM_SETUP_FAILED));
    assert!(start.elapsed() < Duration::from_secs(5), "a malformed command line does not wait for a Job");
}
