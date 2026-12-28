//! The user's yes to deleting what is in a member's folder.

use crate::util::now_ms;

/// Without one nothing of a member's folder is deleted ([`crate::worktree::removing`]). Only the routes can make one, and
/// only for a request in which the user said so just now: no start, no clean-up and no timer has a way to one.
#[derive(Debug, Clone)]
pub struct Confirmed {
    at: i64,
    seen: Option<String>,
}

impl Confirmed {
    /// `seen` is that of the [`crate::worktree::leftovers::Report`] the user said yes to: what changed since stays.
    /// `None`: the user said yes to whatever is there.
    pub(super) fn by_the_user(seen: Option<String>) -> Confirmed {
        Confirmed { at: now_ms(), seen }
    }

    #[cfg(test)]
    pub(crate) fn in_a_test(seen: Option<String>) -> Confirmed {
        Confirmed::by_the_user(seen)
    }

    pub fn at(&self) -> i64 {
        self.at
    }

    pub fn seen(&self) -> Option<&str> {
        self.seen.as_deref()
    }
}
