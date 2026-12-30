//! Turns between the end of a run and an undo of its write-back. The undo is offered as soon as the result
//! is stored as written. A click that comes before the run is given back, or before its end is recorded,
//! waits for that: these are steps in the database only. What takes long, like the removal of the
//! candidate, is not waited for; from there on the end of the run changes only its own fields.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, Weak};
use std::time::Duration;

use tokio::sync::{Mutex, OwnedMutexGuard};

/// How long a click waits. Only a stuck disk or another undo of the same write-back takes that long.
const PATIENCE: Duration = Duration::from_secs(30);

type Turn = Mutex<()>;

#[derive(Default)]
pub struct WrapUps {
    turns: StdMutex<HashMap<String, Weak<Turn>>>,
    #[cfg(test)]
    pub(crate) pause: StdMutex<Option<Arc<Pause>>>,
    #[cfg(test)]
    pub(crate) patience: StdMutex<Option<Duration>>,
}

fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl WrapUps {
    /// Waits for whoever records the end of `run_id` or undoes its write-back now, and keeps the next one
    /// out. Never asked for by a holder of the project's lock: an undo takes that one second.
    pub async fn turn(&self, run_id: &str) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = lock(&self.turns);
            turns.retain(|_, turn| turn.strong_count() > 0);
            let turn = turns.get(run_id).and_then(Weak::upgrade).unwrap_or_default();
            turns.insert(run_id.to_string(), Arc::downgrade(&turn));
            turn
        };
        turn.lock_owned().await
    }

    /// [`WrapUps::turn`] for a click: `None` when it took too long.
    pub async fn turn_of_click(&self, run_id: &str) -> Option<OwnedMutexGuard<()>> {
        let patience = PATIENCE;
        #[cfg(test)]
        let patience = lock(&self.patience).unwrap_or(patience);
        tokio::time::timeout(patience, self.turn(run_id)).await.ok()
    }
}

/// Where a test stops the end of a run, or the click of one that goes on.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum At {
    /// Stored with its result, and not given back yet.
    Stored,
    /// Before the candidate is put away: nobody waits for that.
    PutAway,
    /// A click was looked at, and is about to wait until the last go is put away.
    Checked,
    /// The click is stored, and nothing else is done.
    Claimed,
    /// A member's delivery was read, and it is about to be decided whether it still counts.
    HandedIn,
    /// A member's delivery was settled as counting, and is about to be staged into the candidate.
    Settled,
    /// Its candidate is there, and no run is at work.
    Forked,
    /// The run is stored as one at work, and nobody is asked yet.
    Begun,
    /// Of `take_back`: an approval is stored and its run is not registered yet.
    Approved,
    /// The same of a click on "go on".
    GoingOn,
    /// A run that never began is about to be given back to its card, by a click that found it.
    PuttingBack,
    /// The same by its own end, and it is not registered any more.
    Ending,
    /// What was at work when the kernel stopped is about to be called interrupted, later than at the start.
    Interrupting,
}

#[cfg(test)]
pub(crate) struct Pause {
    pub at: At,
    pub reached: tokio::sync::Notify,
    pub go: tokio::sync::Notify,
}

#[cfg(test)]
impl WrapUps {
    pub(crate) async fn reach(&self, at: At) {
        let pause = lock(&self.pause).clone();
        if let Some(pause) = pause.filter(|pause| pause.at == at) {
            pause.reached.notify_one();
            pause.go.notified().await;
        }
    }

    /// How many hold the turn of `run_id` or wait for it.
    pub(crate) fn asked(&self, run_id: &str) -> usize {
        lock(&self.turns).get(run_id).map_or(0, Weak::strong_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // By the clock of the runtime, which stands still but for `advance`.
    #[tokio::test(start_paused = true)]
    async fn a_click_waits_half_a_minute_and_no_longer() {
        let turns = Arc::new(WrapUps::default());
        let held = turns.turn("r").await;
        let waiting = turns.clone();
        let click = tokio::spawn(async move { waiting.turn_of_click("r").await.is_none() });
        let settle = async || {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
        };
        settle().await;
        tokio::time::advance(Duration::from_millis(29_990)).await;
        settle().await;
        assert!(!click.is_finished(), "gave up early");
        tokio::time::advance(Duration::from_millis(20)).await;
        settle().await;
        assert!(click.is_finished(), "waits without an end");
        assert!(click.await.unwrap());
        drop(held);
        assert!(turns.turn_of_click("r").await.is_some());
    }
}
