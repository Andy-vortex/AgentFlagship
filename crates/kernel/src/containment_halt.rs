//! Pausing a worker's whole tree and letting it go on (platforms.md 16). A tree that was paused is ended as it stands:
//! nothing here, and nothing that ends a tree, lets it run again first.

use std::sync::atomic::Ordering;

#[cfg(target_os = "linux")]
use contain::common::protocol::TreeSignal;

use contain::common::stop::LetGo;

use super::Contained;
#[cfg(any(target_os = "linux", test))]
use super::LinkPhase;
#[cfg(target_os = "linux")]
use super::REQUEST_LIMIT;
use super::lock;

/// What became of [`Contained::pause`] or [`Contained::resume`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Halt {
    /// The whole tree, as far as containment can tell.
    Done,
    /// The leader has exited: there is nothing to pause any more (design 5).
    LeaderGone,
    /// Not done, and why. A pause: all of the tree runs, a part that it had reached was let go. A resume: nobody
    /// was let go, it is as it was.
    Failed(String),
    /// Some of the tree stand and the others run: a resume that did not reach everyone, or a pause that failed and
    /// could not be taken back whole. Either may be asked for again.
    Partly(Partly),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partly {
    /// Who still stands; empty when that could not be seen.
    pub left: Vec<u32>,
    pub why: String,
}

impl Partly {
    /// `partlyPaused` as the interface is told it.
    pub fn told(&self) -> serde_json::Value {
        serde_json::json!({ "pids": self.left, "reason": self.why })
    }
}

/// After a pause that failed because of `why`, and was taken back with `went`.
fn taken_back(why: String, went: LetGo) -> Halt {
    if went.all() {
        return Halt::Failed(why);
    }
    Halt::Partly(Partly {
        why: format!("没能全部停住（{why}），撤回时又没有全部放开（{}）", went.why), left: sorted(went.left)
    })
}

fn resumed(went: LetGo) -> Halt {
    if went.all() {
        Halt::Done
    } else if went.went_on == 0 && !went.unsure {
        Halt::Failed(went.why)
    } else {
        Halt::Partly(Partly { left: sorted(went.left), why: went.why })
    }
}

fn sorted(mut pids: Vec<u32>) -> Vec<u32> {
    pids.sort_unstable();
    pids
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
    /// A worker that is just being started is waited for, while `wanted`. A degraded one is not paused, and on
    /// Linux gets no signal either: whoever left its group and session without the token would go on unseen.
    /// macOS has no degraded terminal (its record of descent names everyone or fails).
    pub(crate) fn pause(&self, wanted: &dyn Fn() -> bool) -> Halt {
        if self.released.load(Ordering::SeqCst) || self.leader_left() {
            return Halt::LeaderGone;
        }
        #[cfg(target_os = "linux")]
        if self.containment == contain::common::Containment::Degraded {
            return Halt::Failed("它是降级启动的，没有收容垫片管着，没法保证全部停住".into());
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
            Some(job) => job.suspend_all(&mut lock(&self.suspended)).map_err(|e| e.to_string()),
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
            Err(why) => match self.run_again() {
                Ok(went) => {
                    self.halted.store(!went.all(), Ordering::SeqCst);
                    taken_back(why, went)
                }
                // Nobody was found, neither standing nor running.
                Err(_) => Halt::Failed(why),
            },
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
        if done.as_ref().is_ok_and(LetGo::all) {
            self.halted.store(false, Ordering::SeqCst);
        }
        match done {
            _ if self.leader_left() => Halt::LeaderGone,
            Ok(went) => resumed(went),
            Err(why) => Halt::Failed(why),
        }
    }

    /// `Err`: nobody is there.
    fn run_again(&self) -> Result<LetGo, String> {
        #[cfg(windows)]
        {
            let mut held = lock(&self.suspended);
            let before = held.pids().len();
            let why = held.resume().map_or_else(|e| e.to_string(), |()| String::new());
            let left = held.pids();
            Ok(LetGo { went_on: before - left.len(), left, unsure: false, why })
        }
        #[cfg(unix)]
        {
            self.continue_everyone()
        }
    }

    /// Only through the shim: nobody else can say of all of it that it stands (`pause` refuses without one).
    #[cfg(target_os = "linux")]
    fn stop_everyone(&self) -> Result<(), String> {
        self.through_shim(TreeSignal::Pause)
    }

    #[cfg(target_os = "macos")]
    fn stop_everyone(&self) -> Result<(), String> {
        // The group at once, then everyone, until nobody new turns up and all of them stand.
        self.leader.signal_group(contain::posix::Signal::Stop).map_err(|e| e.to_string())?;
        match contain::posix::stop_members_with(&self.claim(), &self.lineage, &mut lock(&self.stopped))? {
            0 => Err("没有找到它的进程".into()),
            _ => Ok(()),
        }
    }

    #[cfg(unix)]
    fn continue_everyone(&self) -> Result<LetGo, String> {
        #[cfg(target_os = "linux")]
        if self.uses_shim() {
            return self.continue_through_shim();
        }
        let mut stopped = lock(&self.stopped);
        // Without a table there are still those that were stopped.
        let now: Vec<_> = self.members().map(|(members, _)| members.iter().map(|m| m.id).collect()).unwrap_or_default();
        let group = self.leader.signal_group(contain::posix::Signal::Cont).unwrap_or(false);
        let went = contain::posix::let_go(&now, &stopped);
        if went.all() {
            stopped.clear();
        }
        if went.all() && went.went_on == 0 && !group { Err("没有找到它的进程".into()) } else { Ok(went) }
    }

    /// The shim says how many it could not reach; who of them stands is looked up here.
    #[cfg(target_os = "linux")]
    fn continue_through_shim(&self) -> Result<LetGo, String> {
        use contain::common::protocol::{KernelMessage, ShimMessage};
        let (went_on, why) = match self.ask(KernelMessage::Signal { signal: TreeSignal::Resume }) {
            Some(ShimMessage::Signalled { signalled: 0, failed: 0 }) => return Err("没有找到它的进程".into()),
            Some(ShimMessage::Signalled { signalled, failed: 0 }) => return Ok(LetGo { went_on: signalled as usize, ..LetGo::default() }),
            Some(ShimMessage::Signalled { signalled, failed }) => (signalled as usize, format!("有 {failed} 个进程没有收到继续的信号")),
            _ => (0, "收容垫片没有回应".to_string()),
        };
        let Some(ShimMessage::Members { members, complete }) = self.ask(KernelMessage::List) else {
            return Ok(LetGo { went_on, left: Vec::new(), unsure: true, why });
        };
        match contain::posix::standing_of(&members) {
            Ok(left) => Ok(LetGo { went_on, left, unsure: !complete, why }),
            Err(_) => Ok(LetGo { went_on, left: Vec::new(), unsure: true, why }),
        }
    }

    /// The shim leads the group: signalling that instead would stop the shim itself.
    #[cfg(target_os = "linux")]
    fn through_shim(&self, signal: TreeSignal) -> Result<(), String> {
        use contain::common::protocol::{KernelMessage, ShimMessage};
        match self.ask(KernelMessage::Signal { signal }) {
            Some(ShimMessage::Signalled { signalled: 0, failed: 0 }) => Err("没有找到它的进程".into()),
            Some(ShimMessage::Signalled { failed: 0, .. }) => Ok(()),
            Some(ShimMessage::Signalled { .. }) => Err("没能确认它的进程全部停住，可以再暂停一次".into()),
            _ => Err("收容垫片没有回应".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn what_was_done_in_part_is_called_so_and_who_stands_is_named() {
        let went = |went_on, left: &[u32], unsure| LetGo { went_on, left: left.to_vec(), unsure, why: "w".into() };
        let partly = |left: &[u32], why: &str| Halt::Partly(Partly { left: left.to_vec(), why: why.into() });
        assert_eq!(resumed(went(3, &[], false)), Halt::Done);
        assert_eq!(resumed(went(0, &[7, 5], false)), Halt::Failed("w".into()), "all of it stands as before");
        assert_eq!(resumed(went(1, &[7, 5], false)), partly(&[5, 7], "w"));
        for unseen in [went(0, &[], true), went(2, &[], true)] {
            assert_eq!(resumed(unseen), partly(&[], "w"), "neither called running nor standing");
        }
        assert_eq!(taken_back("p".into(), went(3, &[], false)), Halt::Failed("p".into()), "all of it runs");
        for left in [&[7][..], &[]] {
            let after = taken_back("p".into(), went(0, left, left.is_empty()));
            assert_eq!(after, partly(left, "没能全部停住（p），撤回时又没有全部放开（w）"));
        }
    }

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
