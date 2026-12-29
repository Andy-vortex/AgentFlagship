//! The user's yes to deleting what is in a member's folder.

use crate::util::now_ms;

/// Without one nothing of a member's folder is deleted ([`crate::worktree::removing`]). Only the routes can make one, and
/// only for a request in which the user said so just now: no start, no clean-up and no timer has a way to one.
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
    /// All of it, whatever that is.
    Whatever,
}

impl Confirmed {
    /// The user read a report and said yes to that. `seen` is the one of the report; `None` for anything else: a report
    /// without one did not see everything, and nobody can say yes to it.
    #[cfg_attr(not(test), allow(dead_code))] // For the window that offers to delete leftovers (WP1-UI).
    pub(super) fn to_what_was_seen(seen: &str) -> Option<Confirmed> {
        let whole = seen.len() == 64 && seen.bytes().all(|b| b.is_ascii_hexdigit());
        whole.then(|| Confirmed { at: now_ms(), to: To::Seen(seen.to_string()) })
    }

    /// The user deletes the whole of something, and was told that all that is in it goes.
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
