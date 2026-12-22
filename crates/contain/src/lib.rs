//! Process-tree containment for the AgentFlagship kernel (design
//! `stage1-process-containment.md`, section 2).
//!
//! Every FFI call and every `unsafe` block of the kernel lives in this crate; the kernel crate
//! keeps `#![forbid(unsafe_code)]` and only uses the safe API exported here. Each `unsafe` block
//! carries a `// SAFETY:` comment.
//!
//! The containment shim is not a separate binary: it is the kernel binary started with the hidden
//! `--contain-shim` argument (design 2.0); its logic lives in `shim_unix` and `shim_windows`.
//!
//! Module ownership (design 8.2): `common`, `posix`, `linux`, `macos` and `shim_unix` belong to
//! K1a; `windows` and `shim_windows` to K1b. Each module may narrow its own target inside its file.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod common;

pub mod volume;

#[cfg(unix)]
pub mod posix;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(unix)]
pub mod shim_unix;

#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
pub mod shim_windows;

/// Makes the kernel process hard to reach for the processes it contains (Windows: a narrowed
/// process DACL, see [`windows::harden_current_process`]; elsewhere nothing to do). Call once, as
/// early as possible. A failure is also kept for [`hardening_outcome`], for callers that cannot
/// log yet.
#[cfg(windows)]
pub use windows::{harden_current_process, hardening_outcome};

/// Nothing to do outside Windows: POSIX containment does not rely on the kernel's own handles.
#[cfg(not(windows))]
pub fn harden_current_process() -> std::io::Result<()> {
    Ok(())
}

/// Always `Some(Ok(()))` outside Windows: there is nothing to harden.
#[cfg(not(windows))]
pub fn hardening_outcome() -> Option<&'static Result<(), String>> {
    static DONE: Result<(), String> = Ok(());
    Some(&DONE)
}
