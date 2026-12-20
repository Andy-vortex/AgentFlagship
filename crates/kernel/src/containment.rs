//! The kernel side of process-tree containment (design `stage1-process-containment.md` 2.0, 2.2,
//! 2.2.1, 3.5). Owned by K4; until then the hooks below exist and do nothing.
//!
//! Order in `main`: `divert_shim_args` first, then `init_process`; `start` once the app state
//! exists; `finish` as the last shutdown step, after the database is closed.

use std::ffi::OsString;

use crate::server::Shared;

/// Runs the containment shim when the kernel was started as one
/// (`agentflagship-kernel --contain-shim <mode> <token> -- <program> <args…>`, design 2.0) and
/// returns its exit code; `None` for a normal start. `main` calls it before anything else is set
/// up: no runtime, no data folder, no database, no panic hook. `argv` excludes the program name
/// and is read without UTF-8 conversion, so the CLI's own arguments pass through unchanged.
///
/// Empty until K4: no argument is a shim argument yet.
pub fn divert_shim_args(argv: &[OsString]) -> Option<i32> {
    let _ = argv;
    None
}

/// Process-wide setup that must happen as early as possible, right after the shim check and
/// before the async runtime or any child process exists: on Linux the kernel becomes the
/// fallback child subreaper (design 2.2). Logging is not set up yet here, so a failure has to be
/// kept and reported later (for example from `start`). Runs in `--mcp-stdio` mode too.
///
/// Empty until K4.
pub fn init_process() {
    let _ = contain::harden_current_process(); // outcome kept for contain::hardening_outcome(), to log once logging is up
}

/// Kernel-side containment services, started once the app state exists and before any worker
/// terminal can start: on Linux the control socket the shims connect back to (2.2.1, falls back to
/// degraded mode with a warning, so it never fails the start) and the directed reaping of adopted
/// zombies (2.2).
///
/// Empty until K4.
pub async fn start(state: &Shared) {
    let _ = state;
}

/// Shutdown step 6 (design 3.5): adopted orphans that carry one of this start's tokens are killed
/// after an identity check; those without a token are left alone. Runs after the database is
/// closed, so it must not use it.
///
/// Empty until K4.
pub async fn finish(state: &Shared) {
    let _ = state;
}
