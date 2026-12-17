//! Signalling a child together with everything it started (platforms.md "Process groups").
//!
//! - POSIX: every child is the leader of its own process group (`process_group(0)`, or a new
//!   session for terminals), so one `killpg` reaches its children and grandchildren. Mirrors
//!   `signalGroup` in packages/kernel/src/pty/pty-manager.ts.
//! - Windows: no process groups. The polite step is `taskkill /PID <pid> /T` (asks the windows of
//!   the tree to close), the forced step `taskkill /PID <pid> /T /F` (ends the whole tree). A
//!   grandchild whose parent already exited is no longer in the tree and can survive; a job
//!   object would close that gap but needs `unsafe` or a crate this project does not use yet
//!   (platforms.md lists the gap).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sig {
    Terminate,
    Kill,
    Pause,
    Resume,
}

/// A pid that may be signalled: never 0 or 1 (0 would be the kernel's own group, 1 init).
fn usable(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|p| *p > 1)
}

/// Sends `sig` to the group led by `pid`. With `fallback`, a missing group falls back to the
/// single process. Returns whether something was signalled.
#[cfg(unix)]
pub fn signal(pid: u32, sig: Sig, fallback: bool) -> bool {
    use nix::sys::signal::{Signal, kill, killpg};
    use nix::unistd::Pid;
    let Some(raw) = usable(pid) else { return false };
    let signal = match sig {
        Sig::Terminate => Signal::SIGTERM,
        Sig::Kill => Signal::SIGKILL,
        Sig::Pause => Signal::SIGSTOP,
        Sig::Resume => Signal::SIGCONT,
    };
    if killpg(Pid::from_raw(raw), signal).is_ok() {
        return true;
    }
    fallback && kill(Pid::from_raw(raw), signal).is_ok()
}

#[cfg(windows)]
pub fn signal(pid: u32, sig: Sig, _fallback: bool) -> bool {
    use std::os::windows::process::CommandExt;
    let Some(raw) = usable(pid) else { return false };
    let force = match sig {
        Sig::Terminate => false,
        Sig::Kill => true,
        // No pause on Windows (platforms.md item 16): the caller only pauses its output.
        Sig::Pause | Sig::Resume => return false,
    };
    let root = std::env::var_os("SystemRoot").filter(|r| !r.is_empty()).unwrap_or_else(|| "C:\\Windows".into());
    let taskkill = std::path::PathBuf::from(root).join("System32").join("taskkill.exe");
    let mut command = std::process::Command::new(taskkill);
    command.arg("/PID").arg(raw.to_string()).arg("/T");
    if force {
        command.arg("/F");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command.status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_own_group_and_init_are_never_signalled() {
        assert_eq!(usable(0), None);
        assert_eq!(usable(1), None);
        assert_eq!(usable(u32::MAX), None);
        assert_eq!(usable(1234), Some(1234));
        assert!(!signal(0, Sig::Kill, true));
        assert!(!signal(1, Sig::Terminate, true));
    }
}
