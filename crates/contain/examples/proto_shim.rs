//! K1v V12 prototype of the containment shim (design `stage1-process-containment.md` 2.0, 2.1,
//! 2.2). Experiment only: it has none of the control connection, token or kill-tree logic; it
//! exists to see what standing between the pseudoterminal and the CLI does to the CLI (isatty,
//! window size, colour, Ctrl+C). The product shim is K1a/K1b's (`src/shim_*`).
//!
//! `proto_shim [--ctrl null|handler|none] [--sig design|fixed] -- <program> [args...]`
//!
//! Windows: waits until it is in a Job (`IsProcessInJob`, 10 s, else exit 125), applies the
//! console Ctrl handling of `--ctrl` (`null` = `SetConsoleCtrlHandler(NULL, TRUE)` as 2.1 says,
//! `handler` = a handler routine that swallows the event for the shim only, `reset` = clear an
//! inherited ignore flag first and then install that handler, `none`), then starts
//! the program on the same console and exits with its code. The program is not given
//! `CREATE_NO_WINDOW`: it must attach to the shim's console, which is the (windowless)
//! pseudoconsole.
//!
//! Linux: `PR_SET_CHILD_SUBREAPER`, then the signal setup of `--sig` (`design` = ignore SIGHUP and
//! SIGTERM with `SIG_IGN` as 2.2 says; `fixed` = also ignore SIGINT and SIGQUIT in the shim but
//! reset all four to the default in the child before exec), starts the program in the shim's
//! process group (foreground of the terminal), reaps adopted orphans and exits with the program's
//! status (128 + signal if it was killed).
#![deny(clippy::undocumented_unsafe_blocks)]

use std::process::{Command, ExitCode};

struct Args {
    ctrl: String,
    sig: String,
    program: String,
    rest: Vec<String>,
}

fn parse() -> Result<Args, String> {
    let mut ctrl = "null".to_string();
    let mut sig = "design".to_string();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--ctrl" => ctrl = it.next().ok_or("--ctrl needs a value")?,
            "--sig" => sig = it.next().ok_or("--sig needs a value")?,
            "--" => {
                let program = it.next().ok_or("missing program")?;
                return Ok(Args { ctrl, sig, program, rest: it.collect() });
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Err("missing -- <program>".into())
}

fn main() -> ExitCode {
    let args = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[proto_shim] {e}");
            return ExitCode::from(125);
        }
    };
    ExitCode::from(platform::run(args))
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    fn in_a_job() -> bool {
        let mut result = 0;
        // SAFETY: the pseudo handle of the current process is always valid; `result` outlives the call.
        let ok = unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut result) };
        ok != 0 && result != 0
    }

    unsafe extern "system" fn swallow(_event: u32) -> i32 {
        // Handled for the shim itself; the CLI receives the same event on its own.
        TRUE
    }

    pub fn run(args: Args) -> u8 {
        let _ = &args.sig; // POSIX only
        let start = Instant::now();
        while !in_a_job() {
            if start.elapsed() > Duration::from_secs(10) {
                eprintln!("[proto_shim] not in a job after 10 s");
                return 125;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let ok = match args.ctrl.as_str() {
            // SAFETY: documented use: a null routine with TRUE makes the process ignore Ctrl+C.
            "null" => unsafe { SetConsoleCtrlHandler(None, TRUE) },
            // SAFETY: `swallow` is a valid handler routine for the life of the process.
            "handler" => unsafe { SetConsoleCtrlHandler(Some(swallow), TRUE) },
            // Clear an inherited "ignore Ctrl+C" flag (it is inherited by the CLI), then swallow
            // the event for the shim only with a handler routine (handlers are not inherited).
            // SAFETY: documented uses; `swallow` lives for the life of the process.
            "reset" => unsafe { SetConsoleCtrlHandler(None, FALSE) & SetConsoleCtrlHandler(Some(swallow), TRUE) },
            _ => TRUE,
        };
        if ok == 0 {
            eprintln!("[proto_shim] SetConsoleCtrlHandler failed: {}", std::io::Error::last_os_error());
        }
        if std::env::var_os("K1V_SHIM_VERBOSE").is_some() {
            eprintln!("[proto_shim] in job after {} ms, ctrl={}", start.elapsed().as_millis(), args.ctrl);
        }
        match Command::new(&args.program).args(&args.rest).status() {
            Ok(status) => status.code().unwrap_or(1) as u8,
            Err(e) => {
                eprintln!("[proto_shim] cannot start {}: {e}", args.program);
                127
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::process::CommandExt;

    fn ignore(signals: &[i32]) {
        for &sig in signals {
            // SAFETY: setting SIG_IGN for a catchable signal is always valid.
            unsafe { libc::signal(sig, libc::SIG_IGN) };
        }
    }

    pub fn run(args: Args) -> u8 {
        let _ = &args.ctrl; // Windows only
        #[cfg(target_os = "linux")]
        {
            // SAFETY: PR_SET_CHILD_SUBREAPER takes an integer flag and no pointers.
            let r = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
            if r != 0 {
                eprintln!("[proto_shim] PR_SET_CHILD_SUBREAPER failed: {}", std::io::Error::last_os_error());
            }
        }
        let mut cmd = Command::new(&args.program);
        cmd.args(&args.rest);
        match args.sig.as_str() {
            "design" => ignore(&[libc::SIGHUP, libc::SIGTERM]),
            "fixed" => {
                ignore(&[libc::SIGHUP, libc::SIGTERM, libc::SIGINT, libc::SIGQUIT]);
                // SAFETY: only async-signal-safe `signal` calls between fork and exec.
                unsafe {
                    cmd.pre_exec(|| {
                        for sig in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT, libc::SIGQUIT] {
                            libc::signal(sig, libc::SIG_DFL);
                        }
                        Ok(())
                    });
                }
            }
            _ => {}
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[proto_shim] cannot start {}: {e}", args.program);
                return 127;
            }
        };
        let cli = child.id() as libc::pid_t;
        loop {
            let mut status = 0;
            // SAFETY: `status` outlives the call; the shim's children are all ours (subreaper).
            let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
            if pid == -1 {
                return 1;
            }
            if pid == cli {
                if std::env::var_os("K1V_SHIM_VERBOSE").is_some() {
                    eprintln!("[proto_shim] cli status {status:#x}");
                }
                return if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) as u8 } else { 128 + libc::WTERMSIG(status) as u8 };
            }
        }
    }
}
