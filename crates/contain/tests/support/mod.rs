//! Helpers shared by the K1v probe tests and examples (design `stage1-process-containment.md` 9.1).

#[cfg(windows)]
pub mod win;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(unix)]
pub mod unix;
