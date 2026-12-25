//! Pausing a worker's whole tree and letting it go on (platforms.md 16). A tree that was paused is ended as it stands:
//! nothing here, and nothing that ends a tree, lets it run again first.

use std::sync::atomic::Ordering;

#[cfg(target_os = "linux")]
use contain::common::protocol::TreeSignal;

use super::Contained;
#[cfg(any(target_os = "linux", test))]
use super::LinkPhase;
#[cfg(target_os = "linux")]
use super::REQUEST_LIMIT;
#[cfg(not(target_os = "macos"))]
use super::lock;

/// What became of [`Contained::pause`] or [`Contained::resume`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Halt {
    /// The whole tree, as far as containment can tell.
    Done,
    /// The leader has exited: there is nothing to pause any more (design 5).
    LeaderGone,
    /// Not done, and why. A pause that reached only a part of the tree was taken back.
    Failed(String),
}

/// Waits while the shim is not connected yet, for at most `rounds` naps, and only while `wanted`.
#[cfg(any(target_os = "linux", test))]
fn once_settled(phase: impl Fn() -> LinkPhase, wanted: &dyn Fn() -> bool, rounds: u32, mut nap: impl FnMut()) -> LinkPhase {
    for _ in 0..rounds {
        if phase() != LinkPhase::Pending || !wanted() {
            break;
        }
        nap();
    }
    phase()
}

impl Contained {
    /// Stops the whole tree from running until [`Contained::resume`] (platforms.md 16): Windows
    /// suspends every member of the Job, POSIX sends `SIGSTOP`. Not twice in a row without a resume.
    /// A worker that is just being started is waited for, while `wanted`.
    pub(crate) fn pause(&self, wanted: &dyn Fn() -> bool) -> Halt {
        if self.released.load(Ordering::SeqCst) || self.leader_left() {
            return Halt::LeaderGone;
        }
        #[cfg(target_os = "linux")]
        if self.uses_shim() {
            let nap = std::time::Duration::from_millis(20);
            let rounds = (REQUEST_LIMIT.as_millis() / nap.as_millis()) as u32;
            let phase = || lock(&self.link).phase();
            match once_settled(phase, &|| wanted() && !self.leader_left(), rounds, || std::thread::sleep(nap)) {
                LinkPhase::Pending if !self.leader_left() => return Halt::Failed("成员刚启动，还没准备好，稍后再点".into()),
                LinkPhase::Pending => return Halt::LeaderGone,
                _ => {}
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = wanted;
        self.halted.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        let done = match &*lock(&self.job) {
            Some(job) => job.suspend_all().map(|members| *lock(&self.suspended) = members).map_err(|e| e.to_string()),
            // Degraded: the snapshot misses members whose parent has exited, and those would go on.
            None => Err("它的进程没有收进 Windows 作业，没法保证全部停住".to_string()),
        };
        #[cfg(unix)]
        let done = self.stop_everyone();
        // With the leader gone the rest is about to be ended: it stays as it is.
        if self.leader_left() {
            return Halt::LeaderGone;
        }
        match done {
            Ok(()) => Halt::Done,
            Err(why) => {
                if self.run_again().is_ok() {
                    self.halted.store(false, Ordering::SeqCst);
                }
                Halt::Failed(why)
            }
        }
    }

    /// As if the process had not been put into a Job (design 2.1, degraded). Keep the Job: closing it
    /// ends the members.
    #[cfg(all(test, windows))]
    pub(crate) fn degrade_for_test(&self) -> Option<contain::windows::Job> {
        lock(&self.job).take()
    }

    /// Undoes [`Contained::pause`].
    pub(crate) fn resume(&self) -> Halt {
        if self.released.load(Ordering::SeqCst) || self.leader_left() {
            return Halt::LeaderGone;
        }
        let done = self.run_again();
        if done.is_ok() {
            self.halted.store(false, Ordering::SeqCst);
        }
        match done {
            _ if self.leader_left() => Halt::LeaderGone,
            Ok(()) => Halt::Done,
            Err(why) => Halt::Failed(why),
        }
    }

    fn run_again(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            lock(&self.suspended).resume().map_err(|e| e.to_string())
        }
        #[cfg(unix)]
        {
            self.continue_everyone()
        }
    }

    /// Linux through the shim; without one whatever is in the leader's group or session or carries the token.
    #[cfg(unix)]
    fn stop_everyone(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if self.uses_shim() {
            return self.through_shim(TreeSignal::Pause);
        }
        // The group at once, then everyone, until nobody new turns up and all of them stand.
        self.leader.signal_group(contain::posix::Signal::Stop).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let stopped = contain::posix::stop_members_with(&self.claim(), &self.lineage)?;
        #[cfg(not(target_os = "macos"))]
        let stopped = contain::posix::stop_members(&self.claim())?;
        match stopped {
            0 => Err("没有找到它的进程".into()),
            _ => Ok(()),
        }
    }

    #[cfg(unix)]
    fn continue_everyone(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if self.uses_shim() {
            return self.through_shim(TreeSignal::Resume);
        }
        let signal = contain::posix::Signal::Cont;
        // Who stands starts nobody: one look at the table is all of them.
        let (members, _) = self.members().map_err(|e| e.to_string())?;
        let ids: Vec<_> = members.iter().map(|m| m.id).collect();
        let group = self.leader.signal_group(signal).map_err(|e| e.to_string())?;
        match contain::posix::signal_all(&ids, signal) {
            (0, 0) if !group => Err("没有找到它的进程".into()),
            (_, 0) => Ok(()),
            (_, failed) => Err(format!("有 {failed} 个进程没有收到信号")),
        }
    }

    /// The shim leads the group: signalling that instead would stop the shim itself.
    #[cfg(target_os = "linux")]
    fn through_shim(&self, signal: TreeSignal) -> Result<(), String> {
        use contain::common::protocol::{KernelMessage, ShimMessage};
        match self.ask(KernelMessage::Signal { signal }) {
            Some(ShimMessage::Signalled { signalled: 0, failed: 0 }) => Err("没有找到它的进程".into()),
            Some(ShimMessage::Signalled { failed: 0, .. }) => Ok(()),
            Some(ShimMessage::Signalled { .. }) => Err("它的进程没有全部照做".into()),
            _ => Err("收容垫片没有回应".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// How often it napped, and how it ended, for a shim that is there after `ready` naps.
    fn waited(ready: u32, wanted_for: u32) -> (u32, LinkPhase) {
        let naps = Cell::new(0);
        let phase = || if naps.get() >= ready { LinkPhase::Up } else { LinkPhase::Pending };
        let end = once_settled(phase, &|| naps.get() < wanted_for, 150, || naps.set(naps.get() + 1));
        (naps.get(), end)
    }

    #[test]
    fn a_worker_that_is_just_being_started_is_waited_for_and_not_for_ever() {
        assert_eq!(waited(0, u32::MAX), (0, LinkPhase::Up));
        assert_eq!(waited(7, u32::MAX), (7, LinkPhase::Up));
        assert_eq!(waited(150, u32::MAX), (150, LinkPhase::Up));
        assert_eq!(waited(151, u32::MAX), (150, LinkPhase::Pending));
        // Being stopped meanwhile: nobody waits for a pause.
        assert_eq!(waited(7, 3), (3, LinkPhase::Pending));
        assert_eq!(once_settled(|| LinkPhase::Gone, &|| true, 150, || panic!("over")), LinkPhase::Gone);
    }
}
