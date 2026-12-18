//! The Windows containment shim (`--contain-shim`, design 2.0, 2.1). Owned by K1b.
//!
//! The kernel starts the shim on the executor's pseudoconsole (portable-pty) and puts it into a
//! fresh kill-on-close Job J at once. The shim:
//!
//! 1. waits until it is alone in a kill-on-close Job without breakaway (up to [`JOB_WAIT`]);
//!    otherwise it exits with [`SHIM_SETUP_FAILED`] (125) without starting anything. Being in *some* Job
//!    is not enough: the shim is born inside the kernel's own Job (see
//!    [`crate::windows::Job`] and `own_job_is_ours_alone`).
//! 2. clears an inherited "ignore Ctrl+C" flag (`SetConsoleCtrlHandler(NULL, FALSE)`, so the CLI
//!    inherits "do not ignore"), then installs a handler that swallows Ctrl+C and Ctrl+Break for
//!    the shim alone (handlers are not inherited). Design 2.1 as revised by K1v (V2, V12).
//! 3. starts the CLI on the same console (no `CREATE_NO_WINDOW`: the console is the windowless
//!    pseudoconsole), with the shim-only variables removed from its environment and the
//!    containment token set (design 2.0.1); the CLI is in J from its first instruction because a
//!    child is created in its parent's Job.
//! 4. waits for the CLI and exits with its exit code.
//!
//! There is no control channel on Windows: J's kill-on-close does what the Linux control
//! connection does. The shim has no panic path: every failure becomes an exit code and one line
//! on the console.

use std::ffi::OsString;
use std::io::Write;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{FALSE, TRUE};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::core::BOOL;

use crate::common::{CONTROL_ENV_KEYS, SHIM_SETUP_FAILED, ShimArgs, ShimMode, TOKEN_ENV};
use crate::windows::own_job_is_ours_alone;

/// How long the shim waits to find itself in its Job (design 2.1: 10 s).
pub const JOB_WAIT: Duration = Duration::from_secs(10);

/// Exit code when the CLI could not be started (not found, not executable), as shells use. The
/// message is on the terminal; the CLI never ran.
pub const EXIT_CANNOT_START: i32 = 127;

/// The whole shim for `main`: `None` when `argv` (process arguments without the program name) is
/// not a shim command line ([`ShimArgs::parse`]); otherwise the shim runs and its exit code is
/// returned. A malformed shim command line is [`SHIM_SETUP_FAILED`].
pub fn divert(argv: &[OsString]) -> Option<i32> {
    Some(match ShimArgs::parse(argv)? {
        Ok(args) => run(&args),
        Err(why) => {
            say(format_args!("{why}"));
            SHIM_SETUP_FAILED
        }
    })
}

/// Runs the shim for a parsed command line. Returns the exit code for the shim process: the
/// CLI's own code (all 32 bits, for example `0xC000013A` stays intact through
/// `std::process::exit`), [`SHIM_SETUP_FAILED`] when it never found itself in its Job, or
/// [`EXIT_CANNOT_START`].
///
/// `args.program` is resolved the way `std::process::Command` does (an absolute path is safest),
/// and the arguments are quoted by std for the CLI's command line (MSVC rules; `.bat`/`.cmd`
/// programs get std's batch-file quoting, which refuses arguments it cannot pass safely).
pub fn run(args: &ShimArgs) -> i32 {
    let ShimMode::Pty = args.mode;
    let start = Instant::now();
    while !own_job_is_ours_alone() {
        if start.elapsed() >= JOB_WAIT {
            say(format_args!("not in its containment Job after {} s; the CLI was not started", JOB_WAIT.as_secs()));
            return SHIM_SETUP_FAILED;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if let Err(e) = keep_ctrl_c_for_the_cli() {
        // Containment is intact; only Ctrl+C handling may differ. Say so and go on.
        say(format_args!("could not set up Ctrl+C handling: {e}"));
    }
    let mut cli = Command::new(&args.program);
    cli.args(&args.args);
    for var in CONTROL_ENV_KEYS {
        cli.env_remove(var);
    }
    cli.env(TOKEN_ENV, args.token.to_hex());
    match cli.status() {
        // `code()` is always `Some` on Windows; the u32 exit code is carried bit for bit.
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            say(format_args!("cannot start {}: {e}", args.program.to_string_lossy()));
            EXIT_CANNOT_START
        }
    }
}

/// One line on the shim's stderr (the pseudoconsole). Never panics.
fn say(message: std::fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "[contain-shim] {message}");
}

/// Swallows Ctrl+C and Ctrl+Break for the shim only; anything else (close, logoff, shutdown) gets
/// the default handling.
unsafe extern "system" fn swallow_for_the_shim(event: u32) -> BOOL {
    if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT { TRUE } else { FALSE }
}

fn keep_ctrl_c_for_the_cli() -> std::io::Result<()> {
    // SAFETY: documented use: a null routine with FALSE clears this process's "ignore Ctrl+C"
    // flag, which the CLI then inherits as "do not ignore".
    crate::windows::check(unsafe { SetConsoleCtrlHandler(None, FALSE) })?;
    // SAFETY: `swallow_for_the_shim` is a plain function that lives as long as the process and
    // only reads its argument.
    crate::windows::check(unsafe { SetConsoleCtrlHandler(Some(swallow_for_the_shim), TRUE) })
}
