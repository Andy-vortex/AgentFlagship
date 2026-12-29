//! A made-up system with a clock: looking at it takes time, and processes start others and exit meanwhile. The same rules
//! as for the real ones (`scan_macos_subtree`, `stop_tree`), no process of this machine.

use std::cell::RefCell;

use super::*;
use crate::common::lineage::{Kin, Kinship};
use crate::common::scan::{ScanEntry, SubtreeScan, TokenRead, confirmed_gone, proven_stranger, scan_macos_subtree};
use crate::common::stop::{Reading, stop_tree};
use crate::common::{Identity, Token};

/// Who looks; nobody is below it.
const SHIM: Pid = 99;
const LEAD: Pid = 100;
const UID: u32 = 501;

fn ours() -> Token {
    Token::parse(&"aa".repeat(16)).unwrap()
}

/// What is there to be learnt of a process that is alive.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shows {
    /// Its environment, with our token.
    Token,
    /// Nothing but whom it descends from.
    Descent,
    /// Nothing at all.
    Nothing,
    /// It is known to be somebody else's.
    Stranger,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Runs,
    Stands,
    /// Exited, and nobody has reaped it: listed, without a row.
    Zombie,
    Reaped,
}

struct Process {
    pid: Pid,
    born: u64,
    state: State,
    shows: Shows,
    /// It starts the next one when it is that old, and exits right after. `None`: it stays.
    hop: Option<u64>,
}

struct World {
    now: u64,
    all: Vec<Process>,
    /// How long the evidence takes from the table to the first verdict.
    evidence: u64,
    /// When a process turns up that nobody who runs has started: somebody who stands was still at it.
    late: Option<u64>,
    /// How long it takes to look at one process again.
    slow: u64,
    /// The order of the list on Linux. macOS names the newest first.
    oldest_first: bool,
    /// Nobody is looked at again from then on.
    until: u64,
    /// When each reading of the table and each look at everybody was begun.
    begun: Vec<u64>,
    signalled: HashSet<Pid>,
}

impl World {
    /// The leader, which stands already if it is there, and a chain for each of `hops`: how long each process of it lives.
    fn new(leader: Option<State>, hops: &[u64], shows: Shows, evidence: u64) -> World {
        let mut world = World {
            now: 1_000,
            all: Vec::new(),
            evidence,
            late: None,
            slow: 0,
            oldest_first: false,
            until: u64::MAX,
            begun: Vec::new(),
            signalled: HashSet::new(),
        };
        let mut add = |pid, state, shows, hop| world.all.push(Process { pid, born: 1_000, state, shows, hop });
        leader.into_iter().for_each(|state| add(LEAD, state, Shows::Token, None));
        (200..).zip(hops).for_each(|(pid, &hop)| add(pid, State::Runs, shows, Some(hop)));
        world
    }

    fn passes(&mut self, ms: u64) {
        for _ in 0..ms {
            self.now += 1;
            if self.late == Some(self.now) {
                self.add(Shows::Token, None);
            }
            for i in 0..self.all.len() {
                let Process { born, state, shows, hop, .. } = self.all[i];
                if state == State::Runs && hop.is_some_and(|hop| self.now >= born + hop) {
                    self.all[i].state = State::Reaped;
                    self.add(shows, hop);
                }
            }
        }
    }

    fn add(&mut self, shows: Shows, hop: Option<u64>) {
        let pid = self.all.iter().map(|p| p.pid).max().unwrap_or(LEAD) + 1;
        self.all.push(Process { pid, born: self.now, state: State::Runs, shows, hop });
    }

    fn at(&mut self, pid: Pid) -> Option<&mut Process> {
        self.all.iter_mut().find(|p| p.pid == pid && matches!(p.state, State::Runs | State::Stands))
    }

    fn running(&self) -> usize {
        self.all.iter().filter(|p| p.state == State::Runs && p.shows != Shows::Stranger).count()
    }

    fn listed(&mut self) -> Vec<Pid> {
        self.begun.push(self.now);
        let mut pids: Vec<Pid> = self.all.iter().filter(|p| p.state != State::Reaped).map(|p| p.pid).collect();
        pids.sort_unstable();
        if !self.oldest_first {
            pids.reverse();
        }
        pids
    }

    fn row(&mut self, pid: Pid) -> Option<ScanEntry> {
        let p = self.at(pid)?;
        Some(ScanEntry { pid, ppid: 1, pgid: pid, sid: Some(pid), uid: UID, start: StartTime(p.born), zombie: false })
    }

    fn token(&mut self, pid: Pid) -> TokenRead {
        match self.at(pid).map(|p| p.shows) {
            None => TokenRead::Gone,
            Some(Shows::Token) => TokenRead::Token(ours()),
            Some(_) => TokenRead::Error,
        }
    }
}

struct Descent<'a>(&'a RefCell<World>);

impl Kinship for Descent<'_> {
    fn learn(&mut self, _: &Identity, _: Kin) {}
    fn kin(&mut self, id: &Identity) -> Kin {
        match self.0.borrow_mut().at(id.pid).map(|p| p.shows) {
            None => Kin::Gone,
            Some(Shows::Descent) => Kin::Ours,
            Some(Shows::Stranger) => Kin::Stranger,
            Some(Shows::Token | Shows::Nothing) => Kin::Unknown,
        }
    }
}

/// One reading, as the shim and the kernel make it on macOS.
fn read(world: &RefCell<World>) -> Reading {
    let (rows, exited, stood) = {
        let mut w = world.borrow_mut();
        let pids = w.listed();
        let rows: Vec<ScanEntry> = pids.iter().filter_map(|&pid| w.row(pid)).collect();
        let exited: Vec<Pid> = pids.into_iter().filter(|&pid| w.at(pid).is_none()).collect();
        let stood: HashSet<Pid> = w.all.iter().filter(|p| p.state == State::Stands).map(|p| p.pid).collect();
        let evidence = w.evidence;
        w.passes(evidence);
        (rows, exited, stood)
    };
    let scan: SubtreeScan = scan_macos_subtree(&rows, 0, SHIM, UID, ours(), None, |pid| world.borrow_mut().token(pid), &mut Descent(world));
    let was = |r: &ScanEntry| if scan.strangers.contains(&r.pid) { Was::Stranger(r.start) } else { Was::Judged(r.start) };
    let seen = rows.iter().map(|r| (r.pid, was(r))).chain(exited.into_iter().map(|pid| (pid, Was::Gone))).collect();
    let list = || {
        world.borrow_mut().passes(1);
        Ok(world.borrow_mut().listed())
    };
    let row = |pid| {
        let mut w = world.borrow_mut();
        let slow = w.slow;
        w.passes(slow);
        w.row(pid).map_or(Row::Exited, Row::Runs)
    };
    let stranger = |e: &ScanEntry| {
        let read = world.borrow_mut().token(e.pid);
        proven_stranger(false, Some(read), |t| *t == ours(), || Descent(world).kin(&Identity::new(e.pid, e.start)))
    };
    let again = || {
        let w = world.borrow();
        w.now < w.until
    };
    scan.reading(&stood, || nobody_slipped(seen, list, row, |e| e.start, stranger, again))
}

/// What a pause says after at most `looks` readings.
fn pause(world: &RefCell<World>, mut looks: usize) -> Result<usize, String> {
    pause_while(world, || {
        looks -= 1;
        looks > 0
    })
}

fn pause_while(world: &RefCell<World>, mut again: impl FnMut() -> bool) -> Result<usize, String> {
    stop_tree(
        || Ok(read(world)),
        |ids| {
            let mut w = world.borrow_mut();
            for id in ids {
                w.signalled.insert(id.pid);
                w.at(id.pid).filter(|p| p.born == id.start.0).into_iter().for_each(|p| p.state = State::Stands);
            }
            0
        },
        |_| again(),
    )
}

/// Whether nobody is said to be left after two looks on end, within `looks`.
fn confirmed(world: &RefCell<World>, looks: usize) -> bool {
    (0..looks).any(|_| {
        let look = || {
            let Reading { members, complete, closed } = read(world);
            (members.iter().map(|(id, _)| id.pid).collect(), complete && closed == Closing::Closed)
        };
        confirmed_gone(look).0
    })
}

const HOP: u64 = 40;

#[test]
fn a_tree_whose_members_come_and_go_faster_than_it_is_read_is_never_called_stopped() {
    for shows in [Shows::Token, Shows::Descent] {
        for evidence in [HOP, HOP + 7, HOP * 3] {
            let world = RefCell::new(World::new(Some(State::Stands), &[HOP; 4], shows, evidence));
            let said = pause(&world, 100);
            assert!(world.borrow().running() == 4, "nobody could be caught");
            assert!(said.is_err(), "{shows:?}, {evidence} ms: {said:?} with 4 running");
        }
    }
}

#[test]
fn a_tree_whose_members_come_and_go_is_never_called_gone() {
    for shows in [Shows::Token, Shows::Descent, Shows::Nothing] {
        for evidence in [HOP, HOP + 7, HOP * 3] {
            let world = RefCell::new(World::new(None, &[HOP], shows, evidence));
            assert!(!confirmed(&world, 100), "{shows:?}, {evidence} ms: called gone with {} running", world.borrow().running());
        }
    }
}

/// However long the evidence takes: what is called stopped is, all of it, and a tree that can be caught is.
#[test]
fn whatever_is_called_stopped_does_not_run() {
    let mut stopped = 0;
    for shows in [Shows::Token, Shows::Descent] {
        for evidence in 0..HOP * 2 {
            let world = RefCell::new(World::new(Some(State::Runs), &[HOP, HOP + 3, HOP - 5, HOP + 11], shows, evidence));
            let said = pause(&world, 60);
            let running = world.borrow().running();
            assert!(said.is_err() || running == 0, "{shows:?}, {evidence} ms: {said:?} with {running} running");
            assert!(said.is_ok() || evidence > HOP / 2, "{shows:?}, {evidence} ms: {said:?}");
            stopped += usize::from(said == Ok(5));
        }
    }
    assert!(stopped > 40, "{stopped}");
}

/// The user's own programs come and go as well, and one that has exited is never reaped.
#[test]
fn somebody_elses_processes_neither_keep_a_tree_from_being_called_stopped_or_gone_nor_get_a_signal() {
    for evidence in [3, HOP, HOP * 3] {
        let world = |leader| {
            let mut world = World::new(leader, &[HOP, HOP - 7], Shows::Stranger, evidence);
            world.all.push(Process { pid: 150, born: 1_000, state: State::Zombie, shows: Shows::Nothing, hop: None });
            RefCell::new(world)
        };
        let running = world(Some(State::Runs));
        assert_eq!(pause(&running, 20), Ok(1), "{evidence} ms");
        assert_eq!(running.borrow().signalled, HashSet::from([LEAD]));
        assert!(confirmed(&world(Some(State::Zombie)), 1), "{evidence} ms");
    }
}

/// Somebody builds something meanwhile: strangers exit during every look, some of them right after they were listed.
#[test]
fn a_busy_machine_does_not_keep_a_tree_from_being_called_stopped_or_gone() {
    // Some live for longer than a look takes, so that it finds them gone who were there before; some for a moment.
    let some: Vec<u64> = (101..=140).collect();
    let short = vec![5, 7, 33, 37];
    for (evidence, hops) in [3, HOP, HOP * 3].into_iter().flat_map(|e| [(e, &some), (e, &short)]) {
        let world = |leader| {
            let mut world = World::new(leader, hops, Shows::Stranger, evidence);
            world.all.extend((110..140).map(|pid| Process { pid, born: 1_000, state: State::Runs, shows: Shows::Stranger, hop: None }));
            world.slow = 1;
            world.oldest_first = true;
            RefCell::new(world)
        };
        let running = world(Some(State::Runs));
        assert_eq!(pause(&running, 10), Ok(1), "{evidence} ms, {hops:?}");
        assert_eq!(running.borrow().signalled, HashSet::from([LEAD]));
        assert!(confirmed(&world(None), 5), "{evidence} ms, {hops:?}");
    }
}

#[test]
fn somebody_new_about_whom_nothing_is_known_only_keeps_it_from_being_called_stopped() {
    for evidence in [3, HOP, HOP * 3] {
        let world = RefCell::new(World::new(Some(State::Runs), &[HOP], Shows::Nothing, evidence));
        assert!(pause(&world, 100).is_err(), "{evidence} ms");
        assert_eq!(world.borrow().signalled, HashSet::from([LEAD]), "nobody is signalled on a guess");
    }
}

/// On macOS a process may be shown as standing while it still finishes the call that starts another one.
#[test]
fn whoever_turns_up_before_the_answer_is_stopped_as_well() {
    let world = |late| {
        let mut world = World::new(Some(State::Runs), &[], Shows::Token, 10);
        world.late = late;
        RefCell::new(world)
    };
    let quiet = world(None);
    assert_eq!(pause(&quiet, 20), Ok(1));
    let answered = quiet.borrow().now;
    for at in 1_001..=answered {
        let world = world(Some(at));
        assert_eq!(pause(&world, 20), Ok(2), "turned up at {at} of {answered}");
        assert_eq!(world.borrow().running(), 0);
    }
}

/// A look with the lists that it gets, one after the other: who is there, and since when (`None`: exited meanwhile).
fn look(seen: &[(Pid, Option<u64>)], lists: &[&[(Pid, Option<u64>)]], strangers: &[Pid]) -> (Closing, usize) {
    let (mut taken, now) = (0, RefCell::new(HashMap::<Pid, Option<u64>>::new()));
    let list = || {
        let list = lists.get(taken).unwrap_or(lists.last().unwrap());
        taken += 1;
        *now.borrow_mut() = list.iter().copied().collect();
        Ok(list.iter().map(|&(pid, _)| pid).collect())
    };
    let row = |pid| now.borrow()[&pid].map_or(Row::Exited, |start| Row::Runs((pid, StartTime(start))));
    let was = |pid, start: Option<u64>| match start.map(StartTime) {
        None => Was::Gone,
        Some(start) if strangers.contains(&pid) => Was::Stranger(start),
        Some(start) => Was::Judged(start),
    };
    let seen = seen.iter().map(|&(pid, start)| (pid, was(pid, start))).collect();
    let done = nobody_slipped(seen, list, row, |&(_, start)| start, |(pid, _)| strangers.contains(pid), || true);
    (done, taken)
}

#[test]
fn the_last_look_passes_over_nobody_who_is_not_accounted_for() {
    let seen = [(1, Some(1)), (2, Some(2)), (3, None)];
    assert_eq!(look(&seen, &[&seen], &[]), (Closing::Closed, 1), "who had exited before is no news");
    assert_eq!(look(&seen, &[&[(1, Some(1)), (4, Some(9))]], &[]), (Closing::Slipped, 1), "somebody new");
    assert_eq!(look(&seen, &[&[(1, Some(1)), (4, Some(9))]], &[4]), (Closing::Closed, 1), "a stranger");
    assert_eq!(look(&seen, &[&[(1, Some(1)), (2, Some(9))]], &[]), (Closing::Slipped, 1), "the pid names another one by now");
    assert_eq!(look(&seen, &[&[(3, Some(9))]], &[]), (Closing::Slipped, 1), "and here as well");
    // Somebody exited during the look, new or not: whom he may have started is asked for once more.
    let exits = [(1, Some(1)), (4, None)];
    assert_eq!(look(&seen, &[&exits], &[]), (Closing::Closed, 2));
    assert_eq!(look(&seen, &[&exits, &[(1, Some(1)), (5, Some(9))]], &[]), (Closing::Slipped, 2));
    assert_eq!(look(&seen, &[&[(1, None)], &[(1, None), (5, Some(9))]], &[]), (Closing::Slipped, 2));
    // Whom a stranger started is none of ours, so his exit asks for nothing.
    assert_eq!(look(&seen, &[&[(1, None), (2, Some(2))]], &[1]), (Closing::Closed, 1));
    assert_eq!(look(&seen, &[&[(1, None), (2, None)]], &[1]), (Closing::Closed, 2));
    let endless: Vec<Vec<(Pid, Option<u64>)>> = (10..30).map(|pid| vec![(pid, None)]).collect();
    let endless: Vec<&[(Pid, Option<u64>)]> = endless.iter().map(Vec::as_slice).collect();
    assert_eq!(look(&seen, &endless, &[]), (Closing::Restless, LOOKS), "it ends");
}

#[test]
fn a_list_or_a_row_that_cannot_be_read_closes_nothing() {
    let no = || Err(io::Error::other("no"));
    let said = nobody_slipped(Seen::new(), no, |_| Row::<StartTime>::Exited, |&s| s, |_| true, || true);
    assert_eq!(said, Closing::Unreadable);
    let said = nobody_slipped(Seen::new(), || Ok(vec![7]), |_| Row::<StartTime>::Unreadable, |&s| s, |_| true, || true);
    assert_eq!(said, Closing::Unreadable, "not that somebody turned up");
}

/// The pid of a stranger may name another one by the time of the last look, who has to prove it himself.
#[test]
fn whoever_has_the_pid_of_a_stranger_is_none_by_that() {
    let seen = Seen::from([(1, Was::Stranger(StartTime(1)))]);
    let said = nobody_slipped(seen, || Ok(vec![1]), |_| Row::Runs(StartTime(9)), |&start| start, |_| false, || true);
    assert_eq!(said, Closing::Slipped);
}

/// Whoever waits for the answer gives up after a while and takes the shim for dead, which ends the whole tree. So after the
/// time is up everybody is looked at no more often than without the last look: for the two readings of `stop_tree`.
#[test]
fn nobody_is_looked_at_again_and_again_once_the_time_is_up() {
    let mut most = 0;
    // Somebody lives for a moment, again and again, so that no look is the last one; or all is quiet; or many come and go.
    let many: Vec<u64> = (101..=140).collect();
    for (hops, shows) in [(&[1][..], Shows::Nothing), (&[], Shows::Token), (&many, Shows::Stranger), (&[1, 9], Shows::Nothing)] {
        for limit in 1..400 {
            let world = RefCell::new(World::new(Some(State::Runs), hops, shows, 7));
            world.borrow_mut().slow = 1;
            let until = 1_000 + limit;
            world.borrow_mut().until = until;
            let said = pause_while(&world, || world.borrow().now < until);
            let late = world.borrow().begun.iter().filter(|&&at| at >= until).count();
            assert!(late <= 2, "{hops:?}, {limit} ms: {late} times, {said:?}");
            most = most.max(late);
            assert!(said.is_err() || world.borrow().running() == 0, "{hops:?}, {limit} ms: {said:?}");
        }
    }
    assert!(most > 0, "the time was never up during a reading");
}

/// Many a process lives for a moment only, so whoever is new is looked at before all the others.
#[test]
fn whoever_is_new_is_looked_at_first_and_may_be_gone_before_he_is_placed() {
    let asked = RefCell::new(Vec::new());
    let row = |pid| {
        asked.borrow_mut().push(pid);
        Row::Runs(pid)
    };
    let seen = || Seen::from([(1, Was::Judged(StartTime(1))), (3, Was::Judged(StartTime(1)))]);
    assert!(
        nobody_slipped(seen(), || Ok(vec![1, 2, 3, 4]), row, |_| StartTime(1), |&pid| pid == 2 || pid == 4, || true) == Closing::Closed
    );
    assert_eq!(*asked.borrow(), [4, 2, 3, 1]);
    // There when he was looked at, and gone when it was asked whose he was: asked for once more, and no proof of anything.
    let (rows, lists) = (RefCell::new(0), RefCell::new(0));
    let row = |pid| {
        *rows.borrow_mut() += 1;
        if *rows.borrow() == 1 { Row::Runs(pid) } else { Row::Exited }
    };
    let list = || {
        *lists.borrow_mut() += 1;
        Ok(vec![7])
    };
    assert!(nobody_slipped(Seen::new(), list, row, |_| StartTime(1), |_| false, || true) == Closing::Closed);
    assert_eq!(*lists.borrow(), 2);
}

/// On Linux a process that nobody has reaped still shows whose it was.
#[test]
fn a_zombie_that_is_known_to_be_somebody_elses_is_not_asked_for_again() {
    for (theirs, looks) in [(true, 1), (false, 2)] {
        let lists = RefCell::new(0);
        let list = || {
            *lists.borrow_mut() += 1;
            Ok(vec![7])
        };
        assert!(nobody_slipped(Seen::new(), list, Row::Zombie, |_| StartTime(1), |_: &Pid| theirs, || true) == Closing::Closed);
        assert_eq!(*lists.borrow(), looks);
    }
}

/// The newest come first in the list, and whose they are shows by their parents.
#[test]
fn a_child_is_placed_after_its_parent_whatever_the_order() {
    let known = RefCell::new(HashSet::from([1]));
    let stranger = |&pid: &Pid| {
        let placed = known.borrow().contains(&(pid - 1));
        placed && known.borrow_mut().insert(pid)
    };
    assert!(nobody_slipped(Seen::new(), || Ok(vec![5, 4, 3, 2]), Row::Runs, |_| StartTime(1), stranger, || true) == Closing::Closed);
}

#[test]
fn only_evidence_makes_somebody_new_a_stranger() {
    let theirs = Token::parse(&"bb".repeat(16)).unwrap();
    let all = [Kin::Ours, Kin::Stranger, Kin::Unknown, Kin::Gone, Kin::NoRecord];
    let proven = |read| all.into_iter().filter(|&kin| proven_stranger(false, read, |t| *t == ours(), || kin)).collect::<Vec<_>>();
    assert!(proven(Some(TokenRead::Token(ours()))).is_empty());
    assert_eq!(proven(Some(TokenRead::Token(theirs))), [Kin::Stranger, Kin::Unknown, Kin::NoRecord]);
    for read in [None, Some(TokenRead::NoToken), Some(TokenRead::Error), Some(TokenRead::Gone)] {
        assert_eq!(proven(read), [Kin::Stranger], "{read:?}");
    }
    // In our group or session he is one of ours, whatever his token and his parents say.
    for read in [None, Some(TokenRead::Token(theirs)), Some(TokenRead::NoToken), Some(TokenRead::Error)] {
        assert!(all.into_iter().all(|kin| !proven_stranger(true, read, |t| *t == ours(), || kin)), "{read:?}");
    }
}

/// Linux: the shim is 100, the user's shell 50.
#[test]
fn whoever_is_not_below_the_shim_is_known_by_the_parents() {
    let record = |pid, ppid| ProcessRecord { pid, ppid, start: Some(StartTime(u64::from(pid))) };
    // 300 has a parent that had exited when its own row was read.
    let records = [(1, 0), (2, 0), (50, 1), (100, 50), (101, 100), (300, 299)].map(|(pid, ppid)| record(pid, ppid));
    let parents = || Parents::new(100, &records);
    let placed = [1, 2, 50, 100, 101, 300].map(|pid| parents().below(pid));
    assert_eq!(placed, [Some(false), Some(false), Some(false), Some(true), Some(true), None]);
    let now = |links: &'static [(Pid, Pid)]| move |pid| links.iter().find(|(p, _)| *p == pid).map(|&(_, up)| Some(up)).map_or(Ok(None), Ok);
    let everybody = now(&[(1, 0), (50, 1), (100, 50), (101, 100)]);
    assert!(parents().stranger(400, 50, everybody));
    assert!(parents().stranger(400, 0, everybody), "from outside of the container");
    assert!(!parents().stranger(400, 100, everybody));
    assert!(!parents().stranger(400, 101, everybody));
    // Through somebody who is new as well, a zombie included.
    assert!(!parents().stranger(401, 400, now(&[(1, 0), (400, 101), (401, 400)])));
    assert!(parents().stranger(401, 400, now(&[(1, 0), (400, 50), (401, 400)])));
    // Its parent exited meanwhile, and whoever adopted it says whose it is.
    assert!(!parents().stranger(300, 299, now(&[(1, 0), (300, 100)])));
    assert!(parents().stranger(300, 299, now(&[(1, 0), (300, 1)])));
    // Gone itself: nobody knows. Nor when the parent is there and not shown, unless this system hides everybody else's.
    assert!(!parents().stranger(300, 299, now(&[(1, 0)])));
    assert!(!parents().stranger(300, 299, now(&[(1, 0), (300, 299)])));
    assert!(Parents::new(100, &[record(100, 50), record(300, 299)]).stranger(300, 299, now(&[(100, 50), (300, 299)])));
    // Not when the first process is in the table and is not read now, whatever the reason.
    assert!(!parents().stranger(300, 299, now(&[(300, 299)])));
    // What cannot be read proves nothing, of the parent as of itself, also where the others are hidden.
    let unread = |bad: Pid| {
        move |pid| match pid {
            _ if pid == bad => Err(io::Error::other("too many open files")),
            300 => Ok(Some(299)),
            _ => Ok(None),
        }
    };
    for bad in [299, 300] {
        assert!(!parents().stranger(300, 299, unread(bad)));
        assert!(!Parents::new(100, &[record(100, 50), record(300, 299)]).stranger(300, 299, unread(bad)));
    }
    // Nor does a line of parents that does not end.
    let endless = |pid: Pid| Ok(Some(pid + 1));
    assert!(!parents().stranger(1_000, 1_001, endless));
    // What is found out about one serves for its children.
    let mut kept = parents();
    assert!(kept.stranger(400, 50, everybody) && kept.stranger(401, 400, everybody));
}
