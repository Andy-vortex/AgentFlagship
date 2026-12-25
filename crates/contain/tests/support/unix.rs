//! Clean-up for processes a test starts on Linux and macOS.
#![allow(dead_code)]

use contain::common::{Identity, Pid};
use contain::posix::{self, Signal};

/// Ends a process this test started when the test is over, also when an assertion failed. Goes by
/// pid and start time, so it reaches nobody else after the process has been ended and reaped.
pub struct Ends(pub Identity);

impl Ends {
    pub fn of(pid: Pid) -> Self {
        Self(posix::identity_of(pid).unwrap().expect("the process runs"))
    }
}

impl Drop for Ends {
    fn drop(&mut self) {
        posix::signal_all(&[self.0], Signal::Kill);
    }
}
