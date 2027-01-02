//! The user's yes to deleting what is in a member's folder.

use crate::util::now_ms;

/// What is in a member's folder is deleted only with one ([`crate::worktree::removing`]). Only the routes can make one, and
/// only for a request in which the user said so just now: no start, no clean-up and no timer has a way to one. The
/// clean-up after a member has none: it deletes a folder only when its own look found nothing in it to lose.
#[derive(Debug, Clone)]
pub struct Confirmed {
    at: i64,
    to: To,
}

/// What the user said yes to.
#[derive(Debug, Clone, PartialEq)]
pub enum To {
    /// What a [`crate::worktree::leftovers::Report`] showed; its `seen`. What changed since stays.
    Seen(String),
    /// All of it, whatever that is. Only a test can say that.
    #[cfg_attr(not(test), allow(dead_code))]
    Whatever,
}

impl Confirmed {
    /// The user read a report and said yes to that. `seen` is the one of the report; `None` for anything else: a report
    /// without one did not see everything, and nobody can say yes to it.
    pub(super) fn to_what_was_seen(seen: &str) -> Option<Confirmed> {
        let whole = seen.len() == 64 && seen.bytes().all(|b| b.is_ascii_hexdigit());
        whole.then(|| Confirmed { at: now_ms(), to: To::Seen(seen.to_string()) })
    }

    /// No route has a use for it: between the look and the yes, or right before the deletion, something may be written
    /// that nobody was shown, and this would take it along. The deletion of a conversation goes by what was seen, too.
    #[cfg(test)]
    pub(super) fn to_whatever_is_there() -> Confirmed {
        Confirmed { at: now_ms(), to: To::Whatever }
    }

    /// To `seen` of a report, or to whatever is there.
    #[cfg(test)]
    pub(crate) fn in_a_test(seen: Option<String>) -> Confirmed {
        seen.map_or_else(Confirmed::to_whatever_is_there, |seen| Confirmed::to_what_was_seen(&seen).unwrap())
    }

    pub fn at(&self) -> i64 {
        self.at
    }

    pub fn to(&self) -> &To {
        &self.to
    }
}

/// The user's yes to taking an entry off the leftover list without touching any folder, registration, or branch.
/// Only the routes can make one, and it cannot be passed to deletion ([`Confirmed`]).
#[derive(Debug, Clone)]
pub struct ConfirmedStrikeOut {
    at: i64,
}

impl ConfirmedStrikeOut {
    /// The user asked to strike an entry off the leftover list just now.
    pub(super) fn now() -> Self {
        Self { at: now_ms() }
    }

    #[cfg(test)]
    pub(crate) fn in_a_test() -> Self {
        Self::now()
    }

    pub fn at(&self) -> i64 {
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look that did not see everything must not end up as a yes to everything.
    #[test]
    fn what_was_not_seen_whole_is_no_yes() {
        for seen in ["", "null", "undefined", &"0".repeat(63), &"x".repeat(64)] {
            assert!(Confirmed::to_what_was_seen(seen).is_none(), "{seen}");
        }
        let seen = "0a".repeat(32);
        assert_eq!(Confirmed::to_what_was_seen(&seen).unwrap().to(), &To::Seen(seen));
        assert_eq!(Confirmed::to_whatever_is_there().to(), &To::Whatever);
    }
}
