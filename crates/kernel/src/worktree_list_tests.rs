//! The list with others at it: other programs, and stops.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::*;
use crate::util::test_dir;

fn left(path: PathBuf) -> Leftover {
    let mut one: Leftover = serde_json::from_value(json!({ "path": path, "why": "x", "foundAt": 1, "state": "left" })).unwrap();
    one.note = Some("a line to have something to write".into());
    one
}

/// Another program with the same data folder: this test program once more, for `another_program` alone.
fn another(data: &Path, does: &str) -> Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "worktree::list::tests::another_program", "--ignored", "--nocapture"]);
    command.env("AF_LIST_OF", data).env("AF_LIST_DOES", does).stdout(Stdio::null()).stderr(Stdio::inherit());
    command.spawn().unwrap()
}

fn wait_for(path: &Path) {
    let end = Instant::now() + Duration::from_secs(60);
    while !path.exists() {
        assert!(Instant::now() < end, "{} did not come", path.display());
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// No test by itself: what `another` runs.
#[test]
#[ignore]
fn another_program() {
    let (Some(data), Ok(does)) = (std::env::var_os("AF_LIST_OF").map(PathBuf::from), std::env::var("AF_LIST_DOES")) else { return };
    let list = List::of(&data);
    // All of them at the same time.
    fs::write(data.join(format!("{does}.ready")), "").unwrap();
    wait_for(&data.join("go"));
    match does.as_str() {
        // As a start does it: every entry anew.
        "rewrites" => {
            for round in 0..200 {
                list.change(|all| all.iter_mut().for_each(|one| one.found_at = round)).unwrap();
            }
        }
        "deletes" => {
            let (run, _held) = list.begin_run().unwrap();
            let begin = |all: &mut Vec<Leftover>| (all[0].state, all[0].run) = (State::Removing, Some(run));
            list.change(begin).unwrap();
            fs::write(data.join("deleting"), "").unwrap();
            // Until it is killed.
            std::thread::sleep(Duration::from_secs(60));
        }
        _ => {
            for i in 0..200 {
                list.change(|all| all.push(left(PathBuf::from(format!("{does}-{i}"))))).unwrap();
            }
        }
    }
}

#[test]
fn two_programs_that_write_lose_nothing_of_each_other() {
    let data = test_dir("wt-list-two");
    let list = List::of(&data);
    let mut both = ["one", "two"].map(|name| another(&data, name));
    for name in ["one", "two"] {
        wait_for(&data.join(format!("{name}.ready")));
    }
    fs::write(data.join("go"), "").unwrap();
    // Whoever reads meanwhile sees a whole one.
    while both.iter_mut().any(|child| child.try_wait().unwrap().is_none()) {
        list.entries().unwrap();
    }
    assert!(both.iter_mut().all(|child| child.wait().unwrap().success()));
    assert_eq!(list.entries().unwrap().len(), 400);
}

#[test]
fn that_something_is_being_deleted_outlives_a_start_elsewhere() {
    let data = test_dir("wt-list-begun");
    let list = List::of(&data);
    list.change(|all| all.extend((0..200).map(|i| left(PathBuf::from(format!("m{i}")))))).unwrap();
    let mut other = another(&data, "rewrites");
    wait_for(&data.join("rewrites.ready"));
    fs::write(data.join("go"), "").unwrap();
    for i in 0..200 {
        list.change(|all| all[i].state = State::Removing).unwrap();
        // It is there when the first file goes, and later.
        let all = list.entries().unwrap();
        assert!(all[..=i].iter().all(|one| one.state == State::Removing), "{i}");
    }
    assert!(other.wait().unwrap().success());
    let all = list.entries().unwrap();
    assert!(all.iter().all(|one| one.state == State::Removing && one.found_at == 199));
}

#[test]
fn a_deletion_is_under_way_until_its_program_ends() {
    let data = test_dir("wt-list-run");
    let list = List::of(&data);
    list.change(|all| all.push(left("t1".into()))).unwrap();
    let mut other = another(&data, "deletes");
    fs::write(data.join("go"), "").unwrap();
    wait_for(&data.join("deleting"));
    let one = list.entries().unwrap().remove(0);
    assert!(list.under_way(&one));
    other.kill().unwrap();
    other.wait().unwrap();
    // The system gives it back, on Windows maybe a moment later.
    let end = Instant::now() + Duration::from_secs(30);
    while list.under_way(&one) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!list.of_run(one.run.as_ref().unwrap()).exists(), "its file goes too");

    // In this program as well, and not for one that is not being deleted.
    let (run, held) = list.begin_run().unwrap();
    let mine = Leftover { run: Some(run.clone()), ..one };
    assert!(list.under_way(&mine) && !list.under_way(&Leftover { state: State::Left, ..mine.clone() }));
    assert!(
        !list.under_way(&Leftover { run: None, ..mine.clone() }) && !list.under_way(&Leftover { run: Some("../x".into()), ..mine.clone() })
    );
    drop(held);
    assert!(!list.under_way(&mine) && !list.of_run(&run).exists());
}

/// Another program that has the lock and does nothing: the log says so, once it is long, and the wait goes on.
#[test]
fn a_long_wait_for_the_lock_is_told() {
    let data = test_dir("wt-list-wait");
    let list = List::of(&data);
    let held = list.turn().unwrap();
    let (said, told) = mpsc::channel();
    let waits = {
        let (list, said) = (list.clone(), said.clone());
        thread::spawn(move || {
            let turn = list.turn_or_tell(Duration::from_millis(20), move |lock| said.send(lock.to_path_buf()).unwrap());
            turn.map(drop)
        })
    };
    assert_eq!(told.recv_timeout(Duration::from_secs(30)), Ok(data.join("worktree-leftovers.lock")));
    assert!(!waits.is_finished());
    drop(held);
    waits.join().unwrap().unwrap();
    // Not of a short one: whoever would tell is gone with the lock.
    let held = list.turn().unwrap();
    let waits = {
        let list = list.clone();
        thread::spawn(move || list.turn_or_tell(Duration::from_secs(3600), move |_| said.send(PathBuf::new()).unwrap()).map(drop))
    };
    thread::sleep(Duration::from_millis(50));
    drop(held);
    waits.join().unwrap().unwrap();
    assert_eq!(told.recv_timeout(Duration::from_secs(30)), Err(mpsc::RecvTimeoutError::Disconnected));
}

/// Written beside it and put in its place: whoever reads it has the old one or the new one, also when a stop comes.
#[test]
fn the_list_is_never_half_written() {
    let data = test_dir("wt-list-whole");
    let list = List::of(&data);
    list.change(|all| all.push(left("t1".into()))).unwrap();
    let old = fs::read_to_string(list.path()).unwrap();
    let mut open = File::open(list.path()).unwrap();
    // What a stop left there is no hindrance, and goes.
    let next = list.path().with_extension("tmp");
    fs::write(&next, "{ half").unwrap();
    list.change(|all| all.push(left("t2".into()))).unwrap();
    let mut read = String::new();
    open.read_to_string(&mut read).unwrap();
    assert_eq!(read, old);
    assert!(list.entries().unwrap().len() == 2 && !next.exists());
}
