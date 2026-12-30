//! How the end of a tree is judged: what one look at it says, what may be said of it once it is
//! released, and the rules of the Linux shim link that decide it. Split from `containment.rs`.

use contain::common::Pid;

/// The result of one confirmation check (design 3.2): `confirmed` when no member is left and the
/// list was complete; `pids` are the members still seen (for reporting). Of a degraded start that is
/// as far as anybody can look, and there is nothing to wait for then; whether it is a confirmation is
/// for [`ReleaseOutcome`] to say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Check {
    pub confirmed: bool,
    pub pids: Vec<Pid>,
}

/// Outcome of [`super::Contained::release`] and of the process layer's `Tree::release`: whether the
/// whole tree is known to be gone. `confirmed` is said only by whoever can know it: a Job or a shim
/// that holds every descendant (design 3.2, K1a M1), macOS's record of descent, or a shim that never
/// started anything. Without any of those the best there is to say is [`ReleaseOutcome::leader_only`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReleaseOutcome {
    pub confirmed: bool,
    /// The leader is gone and nobody else was seen, but nobody could have told (a degraded start).
    /// Not a confirmation, and no sign of a survivor either.
    pub leader_only: bool,
    /// How many the shim still saw when it left, `None` when it did not say. `Some(0)`: nobody, and it could not confirm that.
    pub remaining: Option<u32>,
}

/// The log line for [`ReleaseOutcome::leader_only`] of a degraded start.
pub(crate) const LEADER_ONLY: &str = "主进程已结束；这次是降级启动的，没能确认它启动的其他进程都退出了";

impl ReleaseOutcome {
    pub(crate) fn confirmed() -> Self {
        Self { confirmed: true, leader_only: false, remaining: None }
    }

    pub(crate) fn leader_only() -> Self {
        Self { confirmed: false, leader_only: true, remaining: None }
    }

    pub(crate) fn unconfirmed(remaining: Option<u32>) -> Self {
        Self { confirmed: false, leader_only: false, remaining }
    }
}

/// Combines a release outcome with whether the pinned process was actually reaped within the
/// bounded wait: an unreaped process can never be reported as confirmed.
#[cfg(any(unix, test))]
pub(crate) fn apply_reap_outcome(outcome: ReleaseOutcome, reaped: bool) -> ReleaseOutcome {
    if reaped { outcome } else { ReleaseOutcome::unconfirmed(outcome.remaining) }
}

/// Evaluates the shim's reply to `KernelMessage::Exit` (design 3.2, K1a M1): only
/// `Bye { drained: true, .. }` counts as confirmed; `drained: false` or a missing/unexpected reply
/// is unconfirmed.
#[cfg(any(unix, test))]
pub(crate) fn judge_bye(answer: Option<&contain::common::protocol::ShimMessage>) -> ReleaseOutcome {
    match answer {
        Some(contain::common::protocol::ShimMessage::Bye { drained: true, .. }) => ReleaseOutcome::confirmed(),
        Some(contain::common::protocol::ShimMessage::Bye { drained: false, remaining, unseen, .. }) => {
            ReleaseOutcome::unconfirmed(Some(if *unseen { 0 } else { *remaining }))
        }
        _ => ReleaseOutcome::unconfirmed(None),
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkPhase {
    Pending,
    Up,
    NeverUp,
    Gone,
}

/// Monotonic transition rule for the Linux shim link state: once settled into a terminal state
/// (`NeverUp` or `Gone`), later writers cannot overwrite it (e.g. `wait_leader_inner` cannot
/// flip `Gone` or `NeverUp` back to `Up`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn advance_link_phase(current: LinkPhase, next: LinkPhase) -> LinkPhase {
    match (current, next) {
        (LinkPhase::Pending, target) => target,
        (LinkPhase::Up, LinkPhase::Gone) => LinkPhase::Gone,
        (stable, _) => stable,
    }
}

/// Outcome of abandoning or releasing a shim while still in `Pending`: if its one-time gate key
/// was revoked while still unused, the shim never authenticated and therefore never spawned the
/// CLI (`NeverUp`); otherwise the CLI may have started (`Gone`, unconfirmed).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn pending_abandon_phase(key_was_unused: bool) -> LinkPhase {
    if key_was_unused { LinkPhase::NeverUp } else { LinkPhase::Gone }
}

/// Settles `Pending` into `NeverUp` or `Gone` via `revoke_unused`, leaving any non-`Pending`
/// phase untouched (without calling `revoke_unused`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn settle_pending_phase(current: LinkPhase, revoke_unused: impl FnOnce() -> bool) -> LinkPhase {
    if current != LinkPhase::Pending {
        return current;
    }
    advance_link_phase(current, pending_abandon_phase(revoke_unused()))
}

/// Whether `wait_leader_inner` (when exiting without a `ShimLink`) should report `setup_failed`
/// ("执行器没有启动"): only when settlement confirmed [`LinkPhase::NeverUp`].
#[cfg(any(target_os = "linux", test))]
pub(crate) fn should_report_setup_failed(settled: LinkPhase) -> bool {
    settled == LinkPhase::NeverUp
}

/// Lets a test start things as if this system had no containment to give: no Job on Windows, no
/// control socket for the shim elsewhere. For the thread that asks, and for what `process` starts on
/// its behalf on another one.
#[cfg(test)]
pub(crate) mod denied {
    use std::cell::Cell;

    thread_local! { static DENIED: Cell<bool> = const { Cell::new(false) }; }

    pub(crate) struct Denied(bool);

    /// Until the guard is dropped.
    pub(crate) fn deny() -> Denied {
        Denied(DENIED.replace(true))
    }

    pub(crate) fn is_denied() -> bool {
        DENIED.get()
    }

    impl Drop for Denied {
        fn drop(&mut self) {
            DENIED.set(self.0);
        }
    }
}
