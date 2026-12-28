//! Platform-neutral parts shared by every platform module and by the kernel (design
//! `stage1-process-containment.md` 2.0, 2.0.1, 2.2.1, 6). Owned by K1a (8.2).
//!
//! Nothing here makes a system call except the random source of [`Token`] and [`ShimKey`]. The
//! types only carry ideas every platform has (a pid, a start time, how a member was found, polite
//! versus forced); POSIX-only ideas (signals, process groups, pinned leaders) live in
//! [`crate::posix`], Windows-only ones (Jobs, handles) in `crate::windows`.
//!
//! - [`identity`]: who a process is ([`Identity`] = pid + start time) and the pure check that
//!   refuses to act on a process whose start time does not match.
//! - [`token`]: the per-attempt environment token and the one-time shim key, plus the names of the
//!   environment variables that carry them.
//! - [`member`]: the containment results the kernel reports ([`Member`], [`HowFound`],
//!   [`Containment`], [`IdentityStrength`], [`Stop`], [`DirUse`]).
//! - [`tree`]: descendants of a root in a process snapshot.
//! - [`stop`]: how a whole tree is stopped with signals.
//! - [`closing`]: whether somebody slipped through a reading of the process table.
//! - [`lineage`]: descent by the numbers the macOS kernel gives every process, for programs whose
//!   environment it withholds.
//! - [`shim_args`]: the hidden `--contain-shim` command line, built by the kernel and parsed by the
//!   shim (both shims, Linux and Windows).
//! - [`protocol`]: the line-delimited JSON messages between the kernel and the Linux shim (2.2.1),
//!   with size-limited framing.

pub mod closing;
pub mod identity;
pub mod lineage;
pub mod member;
pub mod procargs;
pub mod protocol;
pub mod scan;
pub mod shim_args;
pub mod stop;
pub mod token;
pub mod tree;

pub use identity::{Identity, Pid, StartTime, same_process};
pub use member::{Containment, DirUse, HowFound, IdentityStrength, Member, Stop};
pub use shim_args::{SHIM_FLAG, SHIM_KERNEL_GONE, SHIM_SETUP_FAILED, ShimArgs, ShimLine, ShimMode, ShimStdio};
pub use token::{CONTROL_ENV_KEYS, SHIM_ADDR_ENV, SHIM_KEY_ENV, ShimKey, TOKEN_ENV, Token};
pub use tree::{ProcessRecord, descendants, descendants_of_any};

use std::time::Duration;

/// Exit confirmation retries every 2 s while unconfirmed (design 3.1, TS `EXIT_CONFIRM_RETRY_MS`).
pub const EXIT_CONFIRM_RETRY: Duration = Duration::from_secs(2);
/// An unconfirmed exit is abandoned (work tree quarantined) after 60 s (design 3.1).
pub const EXIT_CONFIRM_LIMIT: Duration = Duration::from_secs(60);
/// How long a pause looks for members that still run (POSIX) before it is given up; below the time that the kernel
/// waits for one answer of the shim.
pub const PAUSE_LIMIT: Duration = Duration::from_secs(2);
/// Grace between the polite and the forced stop step (design 3.1, `process/mod.rs:43`).
pub const KILL_GRACE: Duration = Duration::from_millis(1500);

/// Shim side (2.2.1): how long the shim keeps trying to connect to the kernel.
pub const SHIM_CONNECT_LIMIT: Duration = Duration::from_secs(5);
/// Shim side (2.2.1): pause between two connection attempts.
pub const SHIM_CONNECT_RETRY: Duration = Duration::from_millis(50);
/// Shim side (2.2.1): how long the shim waits for `go` after sending `hello`.
pub const SHIM_GO_LIMIT: Duration = Duration::from_secs(5);
/// Kernel side (2.2.1): a shim that has not authenticated this long after it started is a failed
/// start.
pub const SHIM_AUTH_LIMIT: Duration = Duration::from_secs(10);
/// Shim side (2.2.1): after killing its subtree (end of file, or `exit`), how long the shim waits
/// for the subtree to be empty before it exits anyway.
pub const SHIM_DRAIN_LIMIT: Duration = Duration::from_secs(5);
