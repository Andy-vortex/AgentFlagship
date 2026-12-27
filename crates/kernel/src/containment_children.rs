//! The children this kernel starts itself: the lock around every start, the list of those it knows, and
//! what that says about a process that turns up as its child without being one of them (Linux, where the
//! kernel adopts orphans; the sweep is in `containment.rs`). Split from `containment.rs`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use contain::common::Pid;

use super::{TokenState, lock};

static SPAWN: Mutex<()> = Mutex::new(());

/// The kernel-wide lock around starting a child process. Hold the guard across every spawn
/// (`Command::spawn`, tokio's or std's, and the terminal's `openpty` → `spawn_command`).
///
/// Why (POSIX): portable-pty 0.9.0 calls `libc::openpty` and only afterwards sets `FD_CLOEXEC`
/// on the two descriptors (`unix.rs:22-66`); a child forked by another thread in between keeps
/// the master or slave of another executor's terminal for life (it could type into that
/// executor's CLI or read its output, and an inherited slave keeps the pseudoterminal from
/// closing). With every spawn under this lock no fork can fall into that window. portable-pty's
/// own child closes every inherited descriptor above 2 (`close_random_fds`), so only children
/// started some other way are at risk, but the lock is taken for all.
///
/// Windows needs no lock (std and tokio serialise their spawns internally, portable-pty creates
/// the pseudoconsole's pipes not inheritable and calls `CreateProcessW` with
/// `bInheritHandles = FALSE`); the lock is the same there, merely unneeded.
///
/// Never spawn while holding it from a thread that waits for another spawn, and keep the section
/// short: no waiting for the child. Taken in `process::create` and `PtyManager::start` only (held to
/// that by the test `only_two_places_take_the_spawn_lock`); both register the child before they give it
/// back, which is what [`being_created`] relies on.
pub fn spawn_lock() -> SpawnGuard {
    #[cfg(test)]
    held::take();
    let guard = lock(&SPAWN);
    CREATING.store(true, Ordering::SeqCst);
    SpawnGuard(guard)
}

/// Set while somebody has the spawn lock.
static CREATING: AtomicBool = AtomicBool::new(false);

/// The spawn lock, until it is dropped.
pub struct SpawnGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Drop for SpawnGuard {
    fn drop(&mut self) {
        // Before the lock itself is free: the next one sets it again.
        CREATING.store(false, Ordering::SeqCst);
        #[cfg(test)]
        held::give_back();
    }
}

/// Whether some child may exist that is not registered yet. Takes no lock.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn being_created() -> bool {
    CREATING.load(Ordering::SeqCst)
}

/// Whether this very thread has the spawn lock. A test asks that instead of waiting for a lock that
/// nobody gives back, and a thread that takes it twice fails at once instead of waiting for itself.
#[cfg(test)]
pub(crate) mod held {
    use std::cell::Cell;

    thread_local! {
        static HERE: Cell<bool> = const { Cell::new(false) };
        static REGISTERED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    pub(crate) fn here() -> bool {
        HERE.get()
    }

    pub(super) fn take() {
        assert!(!HERE.replace(true), "this thread has the spawn lock already and would wait for itself");
    }

    pub(super) fn give_back() {
        HERE.set(false);
    }

    pub(super) fn registered() {
        REGISTERED.set(Some(here()));
    }

    /// Whether this thread had the lock when it last registered a child; `None`: it has registered none
    /// since this was last asked.
    pub(crate) fn when_registered() -> Option<bool> {
        REGISTERED.take()
    }
}

/// Children the kernel started itself and waits for (pinned terminal leaders and process-layer
/// children). The adopted-children sweep never touches them (design 2.2: "已知表来自 process/pty
/// 的登记").
static KNOWN: LazyLock<Mutex<HashSet<Pid>>> = LazyLock::new(Mutex::default);

/// Records a child this process started and will reap itself.
pub fn register_child(pid: Pid) {
    #[cfg(test)]
    held::registered();
    lock(&KNOWN).insert(pid);
}

/// Forgets a child recorded with [`register_child`], once it has been reaped.
pub fn unregister_child(pid: Pid) {
    lock(&KNOWN).remove(&pid);
}

/// RAII guard that registers a child PID in `KNOWN` on creation and unregisters it automatically
/// on [`KnownChildGuard::unregister`] or [`Drop`].
pub(crate) struct KnownChildGuard {
    pid: Pid,
    active: AtomicBool,
}

impl KnownChildGuard {
    pub(crate) fn register(pid: Pid) -> Self {
        register_child(pid);
        Self { pid, active: AtomicBool::new(true) }
    }

    pub(crate) fn unregister(&self) {
        if self.active.swap(false, Ordering::SeqCst) {
            unregister_child(self.pid);
        }
    }
}

impl Drop for KnownChildGuard {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Snapshot of all currently registered child process ids.
pub fn known_children() -> Vec<Pid> {
    lock(&KNOWN).iter().copied().collect()
}

/// The same as a set, for the sweep.
#[cfg(target_os = "linux")]
pub(super) fn known() -> HashSet<Pid> {
    lock(&KNOWN).clone()
}

#[cfg(test)]
pub(crate) fn is_known_child(pid: Pid) -> bool {
    lock(&KNOWN).contains(&pid)
}

/// What to do with one process the kernel adopted as subreaper (design 2.2, 6, 9.2 #5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum Adopted {
    /// A zombie: reap it with a directed `waitpid`.
    Reap,
    /// Carries the token of a running attempt: that executor's confirmation handles it.
    Leave,
    /// Carries the token of an ended attempt, but executors run: kill it later.
    Wait,
    /// Carries the token of an ended attempt and nothing runs (or the kernel shuts down): kill it.
    Kill,
    /// No token of ours: only report it, never signal it.
    Report,
}

/// The rules of 2.2 for one adopted process. `idle` is true when no executor terminal runs, or
/// at shutdown.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn judge_adopted(zombie: bool, token: TokenState, idle: bool) -> Adopted {
    if zombie {
        return Adopted::Reap;
    }
    match token {
        TokenState::Running => Adopted::Leave,
        TokenState::Ended if idle => Adopted::Kill,
        TokenState::Ended => Adopted::Wait,
        TokenState::Absent | TokenState::Foreign => Adopted::Report,
    }
}

/// What becomes of `found` while some child of our own may not be registered yet: it looks like an
/// adopted one then. Neither reaped (its starter pins it next, and would be left with a bare number)
/// nor reported; the next pass sees who it is. The others carry a token, which says whose they are.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn spare_the_unregistered(found: Adopted, creating: bool) -> Adopted {
    match found {
        Adopted::Reap | Adopted::Report if creating => Adopted::Wait,
        other => other,
    }
}
