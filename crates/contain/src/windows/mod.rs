//! Windows: Job Objects (create, assign, resume a suspended child, terminate, query), Toolhelp
//! snapshots, the folder-in-use probe and the degraded tree kill (design
//! `stage1-process-containment.md` 2.1, 5). Owned by K1b.
//!
//! How the kernel uses it:
//!
//! - **Process layer** (K3): add [`CREATE_SUSPENDED`] to the creation flags, spawn, wrap the
//!   child with [`Process::from_raw_pinned`] (tokio's `Child::raw_handle` and `Child::id`), then
//!   [`Job::adopt_suspended`]. Stop with [`Job::terminate`], confirm with [`Job::is_empty`].
//! - **PTY executors** (K4): start the shim through portable-pty, wrap its handle with
//!   [`Process::from_raw_pinned`] (`Child::as_raw_handle`, `Child::process_id`) and
//!   [`Job::assign`] it right away; the shim ([`crate::shim_windows`]) starts the CLI only once
//!   it sees itself alone in a kill-on-close Job.
//! - **Pause and resume of a worker**: [`Job::suspend_all`], [`Suspended::resume`].
//! - **Quarantine and reclaim** (K6): [`probe_folder`].
//! - If assigning fails: [`degraded::kill_tree`] (log a warning, report `degraded`).
//! - **Kernel start**: [`harden_current_process`] (through [`crate::harden_current_process`]) so
//!   members cannot reach the kernel to steal its Job handles or start processes with it as the
//!   parent; and [`tie_children`], so that no child outlives the kernel, not even one the kernel had
//!   created but not yet put into its Job when it was killed.
//!
//! Every handle is an `OwnedHandle` inside these types and is closed on drop.

mod changed;
pub mod degraded;
mod harden;
mod job;
mod lifetime;
mod occupancy;
mod process;
mod standing;
mod sys;
pub mod toolhelp;

pub use changed::metadata_and_change;
pub use harden::{USER_RIGHTS, harden_current_process, hardening_outcome};
pub(crate) use job::own_job_is_ours_alone;
pub use job::{Job, Suspended, TERMINATED_EXIT_CODE};
pub use lifetime::tie_children;
pub use occupancy::probe_folder;
pub use process::Process;
pub(crate) use sys::check;

/// `CREATE_SUSPENDED`, for `creation_flags` of a child that [`Job::adopt_suspended`] will take.
pub const CREATE_SUSPENDED: u32 = windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

/// `CREATE_NO_WINDOW`, for children that must never show a console window.
pub const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
