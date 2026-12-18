//! The kernel side of process-tree containment (design `stage1-process-containment.md` 2.0, 2.2).
//! Owned by K4; until then only the argument hook exists and it does nothing.

use std::ffi::OsString;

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
