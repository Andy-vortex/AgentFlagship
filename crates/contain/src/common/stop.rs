//! Stopping a whole tree with signals (`SIGSTOP`), as a Job is stopped on Windows: what is called stopped does not run,
//! all of it. Pure: the caller reads the process table, sends the signal and keeps the time.

use std::collections::HashSet;
use std::io;

use super::closing::Closing;
use super::{Identity, Pid};

/// Why a pause is given up when the last reading was not closed.
fn not_closed(closing: Closing) -> &'static str {
    match closing {
        Closing::Closed => "",
        Closing::Slipped => "不断有新的进程出现，没能确认全部停住，可以再暂停一次",
        Closing::Restless => "一直有进程在退出，没能确认全部停住，可以再暂停一次",
        Closing::Unreadable => "有进程的信息读不出来，没能确认全部停住，可以再暂停一次",
        Closing::NotLooked => "时间到了，没能确认全部停住，可以再暂停一次",
    }
}

/// What one reading of the process table says about the tree.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The live members, each with whether it stands still already.
    pub members: Vec<(Identity, bool)>,
    /// Every process was read, and none could be a member without that being known.
    pub complete: bool,
    /// Whether nobody slipped through while it was made ([`super::closing::nobody_slipped`]). Only looked at when the reading
    /// would count otherwise.
    pub closed: Closing,
}

impl Reading {
    /// `closed` is asked last, and only when everybody who was read stands (or nobody is there).
    pub fn new(members: Vec<(Identity, bool)>, complete: bool, closed: impl FnOnce() -> Closing) -> Self {
        let closed = if complete && members.iter().all(|(_, stands)| *stands) { closed() } else { Closing::NotLooked };
        Self { members, complete, closed }
    }
}

/// Stops every member; `Ok` says how many there are.
///
/// A member goes on, and may start others, until its signal has arrived. So the table is read until two readings on end
/// were complete, named nobody new, showed every member standing and were closed: nobody was there at the end of one who
/// had not been read and could be a member. Without that a member that starts another one and exits, instead of being
/// stopped, takes both out of the reading. A process that stands starts nothing, so one such reading would do if a process
/// were shown as standing only once it does. On macOS nothing proves that (it may still finish a call that starts
/// another), and the second one finds whoever turned up since.
///
/// `stop` signals the members it is given and says how many it could not. `again` is asked before each further reading
/// with whether anything was new in the last one (it may wait then if not); `false`: the time is up. The second of the two
/// readings is made without asking, so `read` must not look again and again by itself once the time is up. On an error a
/// part of the tree may stand: the caller lets it go on.
pub fn stop_tree(
    mut read: impl FnMut() -> io::Result<Reading>,
    mut stop: impl FnMut(&[Identity]) -> u32,
    mut again: impl FnMut(bool) -> bool,
) -> Result<usize, String> {
    let mut known: HashSet<Identity> = HashSet::new();
    let mut standing = 0;
    loop {
        let mut slipped = false;
        let (new, why) = match read() {
            Err(error) => (Vec::new(), format!("读不出进程表（{error}）")),
            Ok(reading) => {
                let new: Vec<Identity> = reading.members.iter().map(|(id, _)| *id).filter(|id| known.insert(*id)).collect();
                let running = reading.members.iter().filter(|(_, stands)| !stands).count();
                if !reading.complete {
                    (new, "有进程看不出是不是它的".to_string())
                } else if !new.is_empty() {
                    (new, "它一直在生新的进程".to_string())
                } else if running > 0 {
                    (new, format!("有 {running} 个进程没有停下"))
                } else if reading.closed != Closing::Closed {
                    slipped = true;
                    (new, not_closed(reading.closed).to_string())
                } else if standing == 1 {
                    return Ok(reading.members.len());
                } else {
                    standing = 1;
                    continue;
                }
            }
        };
        standing = 0;
        let missed = if new.is_empty() { 0 } else { stop(&new) };
        if missed > 0 {
            return Err(format!("有 {missed} 个进程没有收到信号"));
        }
        if !again(!new.is_empty() || slipped) {
            return Err(why);
        }
    }
}

/// What came of letting a stopped tree go on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LetGo {
    /// How many were let go.
    pub went_on: usize,
    /// Who still stands.
    pub left: Vec<Pid>,
    /// Somebody was not let go, and it could not be seen whether that one stands.
    pub unsure: bool,
    /// Why not all of them.
    pub why: String,
}

impl LetGo {
    pub fn all(&self) -> bool {
        self.left.is_empty() && !self.unsure
    }
}

/// Lets go whoever is a member `now` or was `stopped` as one, each once. Who stands starts nobody, so together these are
/// all of them; the second list is for a member that cannot be told to be one any more (its parent is gone, say).
///
/// `send` signals one: `Ok(false)` when it is gone. `stands`: whether one that got no signal stands, if that can be seen.
pub fn let_go(
    now: &[Identity],
    stopped: &[Identity],
    mut send: impl FnMut(&Identity) -> io::Result<bool>,
    stands: impl Fn(&Identity) -> Option<bool>,
) -> LetGo {
    let mut done = LetGo::default();
    let mut seen = HashSet::new();
    for id in now.iter().chain(stopped).filter(|id| seen.insert(**id)) {
        let Err(error) = send(id).map(|sent| done.went_on += usize::from(sent)) else { continue };
        match stands(id) {
            // It never stood.
            Some(false) => continue,
            Some(true) => done.left.push(id.pid),
            None => done.unsure = true,
        }
        done.why = format!("有进程没有收到继续的信号：{error}");
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::StartTime;
    use std::cell::RefCell;

    /// A tree whose members run until they were signalled and the table is read once more; a running one may start another.
    #[derive(Default)]
    struct Tree {
        members: Vec<(Pid, u32)>,
        /// How many each reading starts, by members that still run.
        births: Vec<usize>,
        incomplete: Vec<bool>,
        /// What came of the last look of each reading.
        closed: Vec<Closing>,
        /// Never reached by a signal / signalled and never standing.
        deaf: Option<Pid>,
        slow: Option<Pid>,
        readings: usize,
    }

    const RUNS: u32 = 0;
    const SIGNALLED: u32 = 1;
    const STANDS: u32 = 2;

    fn id(pid: Pid) -> Identity {
        Identity::new(pid, StartTime(u64::from(pid)))
    }

    fn run(tree: Tree, readings: usize) -> (Result<usize, String>, Tree) {
        let tree = RefCell::new(tree);
        let left = std::cell::Cell::new(readings);
        let done = stop_tree(
            || {
                let mut t = tree.borrow_mut();
                let at = t.readings;
                t.readings += 1;
                // Read one after the other: who is started behind the reader is not in it, and whoever started him
                // may stand by the time that he is read himself.
                let there: Vec<Pid> = t.members.iter().map(|&(pid, _)| pid).collect();
                if t.members.iter().any(|&(_, state)| state != STANDS) {
                    for _ in 0..t.births.get(at).copied().unwrap_or(0) {
                        let next = t.members.len() as Pid + 1;
                        t.members.push((next, RUNS));
                    }
                }
                let slow = t.slow;
                t.members
                    .iter_mut()
                    .filter(|(pid, state)| *state == SIGNALLED && Some(*pid) != slow)
                    .for_each(|(_, state)| *state = STANDS);
                let shown =
                    t.members.iter().filter(|(pid, _)| there.contains(pid)).map(|&(pid, state)| (id(pid), state == STANDS)).collect();
                Ok(Reading::new(shown, !t.incomplete.get(at).copied().unwrap_or(false), || {
                    t.closed.get(at).copied().unwrap_or(Closing::Closed)
                }))
            },
            |ids| {
                let mut t = tree.borrow_mut();
                let deaf = t.deaf;
                for (pid, state) in &mut t.members {
                    if ids.contains(&id(*pid)) && Some(*pid) != deaf {
                        *state = SIGNALLED;
                    }
                }
                u32::from(ids.iter().any(|i| Some(i.pid) == deaf))
            },
            |_| {
                left.set(left.get() - 1);
                left.get() > 0
            },
        );
        (done, tree.into_inner())
    }

    #[test]
    fn whoever_is_started_while_the_others_are_being_stopped_is_stopped_too() {
        for births in [vec![], vec![1], vec![0, 1], vec![0, 0, 1], vec![1, 1, 1], vec![3, 0, 2, 0, 1]] {
            let (done, tree) = run(Tree { members: vec![(1, RUNS)], births: births.clone(), ..Tree::default() }, 100);
            assert_eq!(done, Ok(tree.members.len()), "{births:?}");
            assert!(tree.members.iter().all(|&(_, state)| state == STANDS), "{births:?}: {:?}", tree.members);
        }
    }

    #[test]
    fn who_could_not_be_let_go_is_named_and_everybody_else_goes_on() {
        let sent = RefCell::new(Vec::new());
        let go = |refused: &[Pid], stands: fn(&Identity) -> Option<bool>| {
            sent.borrow_mut().clear();
            let send = |i: &Identity| {
                sent.borrow_mut().push(i.pid);
                match i.pid {
                    pid if refused.contains(&pid) => Err(io::Error::other("no")),
                    9 => Ok(false),
                    _ => Ok(true),
                }
            };
            // 3 was stopped and is not recognised any more; 9 has gone meanwhile.
            let_go(&[id(1), id(2)], &[id(1), id(2), id(3), id(9)], send, stands)
        };
        assert_eq!(go(&[], |_| panic!("nobody was refused")), LetGo { went_on: 3, ..LetGo::default() });
        assert_eq!(*sent.borrow(), [1, 2, 3, 9], "each once");
        let part = go(&[2], |_| Some(true));
        assert_eq!((part.went_on, &part.left[..], part.unsure, part.all()), (2, &[2][..], false, false));
        assert!(part.why.contains("no"));
        let unseen = go(&[3], |_| None);
        assert_eq!((unseen.went_on, &unseen.left[..], unseen.unsure, unseen.all()), (2, &[][..], true, false));
        // Another user's, say: it was never stopped.
        assert!(go(&[2], |_| Some(false)).all());
        let none = go(&[1, 2, 3], |_| Some(true));
        assert_eq!((none.went_on, &none.left[..]), (0, &[1, 2, 3][..]));
        assert_eq!(*sent.borrow(), [1, 2, 3, 9], "nobody is left out because of another one");
    }

    #[test]
    fn what_is_not_known_to_stand_is_never_called_stopped() {
        let two = || vec![(1, RUNS), (2, RUNS)];
        let (done, _) = run(Tree { members: two(), deaf: Some(2), ..Tree::default() }, 100);
        assert_eq!(done, Err("有 1 个进程没有收到信号".into()));
        let (done, _) = run(Tree { members: two(), slow: Some(2), ..Tree::default() }, 20);
        assert_eq!(done, Err("有 1 个进程没有停下".into()));
        let (done, _) = run(Tree { members: two(), births: vec![1; 100], ..Tree::default() }, 20);
        assert_eq!(done, Err("它一直在生新的进程".into()));
        let (done, _) = run(Tree { members: two(), incomplete: vec![true; 100], ..Tree::default() }, 20);
        assert_eq!(done, Err("有进程看不出是不是它的".into()));
        // Known a moment later: it counts from there on, and the clean reading before that does not.
        let (done, tree) = run(Tree { members: two(), incomplete: vec![false, false, true], ..Tree::default() }, 20);
        assert_eq!((done, tree.readings), (Ok(2), 5));
        // Why is said as it was: that new ones turn up is not said when a row could not be read.
        for (closing, why) in [
            (Closing::Slipped, "不断有新的进程出现，没能确认全部停住，可以再暂停一次"),
            (Closing::Restless, "一直有进程在退出，没能确认全部停住，可以再暂停一次"),
            (Closing::Unreadable, "有进程的信息读不出来，没能确认全部停住，可以再暂停一次"),
            (Closing::NotLooked, "时间到了，没能确认全部停住，可以再暂停一次"),
        ] {
            let (done, _) = run(Tree { members: two(), closed: vec![closing; 100], ..Tree::default() }, 20);
            assert_eq!(done, Err(why.into()));
        }
        // The clean reading before one that was not closed does not count.
        let (done, tree) =
            run(Tree { members: two(), closed: vec![Closing::Closed, Closing::Closed, Closing::Slipped], ..Tree::default() }, 20);
        assert_eq!((done, tree.readings), (Ok(2), 5));
        let mut asked = 2;
        let unread = stop_tree(
            || Err(io::Error::other("no")),
            |_| 0,
            |_| {
                asked -= 1;
                asked > 0
            },
        );
        assert_eq!(unread, Err("读不出进程表（no）".into()));
    }
}
