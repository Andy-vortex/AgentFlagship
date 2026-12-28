//! How many files the kernel may have open at once (POSIX `RLIMIT_NOFILE`), and what to say when
//! none is left.
//!
//! macOS gives a program started from the desktop a soft limit of 256. A running member holds about
//! four of the kernel's descriptors (a macOS terminal one more, for its guard), more while it starts,
//! and every database file, page and request takes some too. So the kernel raises its own soft limit
//! once, at its start, to [`WANTED`].
//!
//! **Why 1024.** It is room for well over a hundred members, whose own processes use up the machine
//! first, and it is what a Linux desktop session has anyway. It is also the largest limit under which
//! every descriptor fits into an `fd_set`: a program that waits with `select()` writes past the end of
//! one when it is given descriptor 1024 or above.
//!
//! **Children inherit it.** So nothing is put back when a member's CLI or git is started: they get what
//! they would have on an ordinary Linux desktop. Whoever raises [`WANTED`] above `FD_SETSIZE` has to
//! put the old limit back for them. A limit that was higher already is left as it is, for both.
//!
//! Windows has no such limit; nothing here does anything there.

/// The soft limit the kernel asks for.
#[cfg_attr(not(unix), allow(dead_code))]
pub const WANTED: u64 = 1024;

/// With fewer descriptors left than this, whatever just failed is put down to the limit: SQLite and the
/// name lookup do not pass on why they could not open something.
#[cfg(unix)]
const SPARE: usize = 4;

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Raised {
    before: u64,
    after: u64,
    hard: u64,
}

/// Raises the soft limit from `soft` to [`WANTED`], or to `hard` if that is less, and never lowers it. The
/// system may refuse a value below the hard limit (macOS does above `kern.maxfilesperproc`): then half
/// the way is tried, and so on.
#[cfg_attr(not(unix), allow(dead_code))]
fn raise_with(soft: u64, hard: u64, mut set: impl FnMut(u64) -> bool) -> Raised {
    let mut target = WANTED.min(hard);
    while target > soft {
        if set(target) {
            return Raised { before: soft, after: target, hard };
        }
        target = soft + (target - soft) / 2;
    }
    Raised { before: soft, after: soft, hard }
}

/// Raises the limit of this process and logs what came of it. Failing to is no reason not to start.
#[cfg(unix)]
pub fn raise_at_start() {
    use crate::logging;
    use nix::sys::resource::{RLIM_INFINITY, Resource, getrlimit, setrlimit};
    use serde_json::json;

    let (soft, hard) = match getrlimit(Resource::RLIMIT_NOFILE) {
        Ok(limits) => limits,
        Err(error) => {
            logging::warn("KERNEL", "读不到打开文件数的上限，按系统给的运行", json!({ "error": error.to_string() }));
            return;
        }
    };
    let mut refused = None;
    let raised = raise_with(soft, hard, |to| match setrlimit(Resource::RLIMIT_NOFILE, to, hard) {
        Ok(()) => true,
        Err(error) => {
            refused = Some(error.to_string());
            false
        }
    });
    let shown = |n: u64| if n == RLIM_INFINITY { json!("unlimited") } else { json!(n) };
    let fields = json!({ "before": shown(raised.before), "after": shown(raised.after), "hard": shown(raised.hard), "refused": refused });
    if raised.after < WANTED {
        logging::warn("KERNEL", "打开文件数的上限偏低，同时运行的成员多时可能起不来", fields);
    } else {
        logging::info("KERNEL", "打开文件数的上限", fields);
    }
}

#[cfg(not(unix))]
pub fn raise_at_start() {}

/// Which limit an error text names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Full {
    /// `EMFILE`: this process has no descriptor left.
    Kernel,
    /// `ENFILE`: the whole system has none.
    System,
}

/// Reads the limit out of an error text: as `std` ends it, or as portable-pty quotes it (`Os { code: 24, .. }`).
/// The numbers mean something else on Windows.
fn named(error: &str, unix: bool) -> Option<Full> {
    let has = |n: u8| error.contains(&format!("(os error {n})")) || error.contains(&format!("Os {{ code: {n},"));
    match () {
        _ if !unix => None,
        _ if has(24) => Some(Full::Kernel),
        _ if has(23) => Some(Full::System),
        _ => None,
    }
}

fn told(full: Full, limit: Option<u64>) -> String {
    match full {
        Full::Kernel => {
            let limit = limit.map(|n| format!("（{n} 个）")).unwrap_or_default();
            format!(
                "本程序同时打开的文件和连接到了系统给的上限{limit}。请等正在运行的成员结束，或停掉几个，再重试；\
                 经常这样的话，需要调大系统允许本程序打开的文件数（终端里是 ulimit -n），再重新启动本程序。"
            )
        }
        Full::System => "整台电脑同时打开的文件到了系统上限。请关掉一些程序再重试。".into(),
    }
}

#[cfg(unix)]
fn limit() -> Option<u64> {
    nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_NOFILE).ok().map(|(soft, _)| soft)
}

#[cfg(not(unix))]
fn limit() -> Option<u64> {
    None
}

/// What to tell the user when `error` says that no file could be opened any more: what is full, and what
/// to do. `None` for every other error.
pub fn reason(error: &str) -> Option<String> {
    named(error, cfg!(unix)).map(|full| told(full, limit()))
}

/// The same for an error that does not say why: asks the system whether a few more files could be opened now.
#[cfg(unix)]
pub fn reason_now(error: &str) -> Option<String> {
    reason(error).or_else(|| {
        let spare: Result<Vec<_>, _> = (0..SPARE).map(|_| std::fs::File::open("/dev/null")).collect();
        reason(&spare.err()?.to_string())
    })
}

#[cfg(not(unix))]
pub fn reason_now(error: &str) -> Option<String> {
    reason(error)
}

#[cfg(test)]
#[path = "open_files_tests.rs"]
mod tests;
