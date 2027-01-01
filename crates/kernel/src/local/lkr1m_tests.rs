//! LKR1M: where the line of readers meets the line of killed git's locks. A writer keeps every supervisor CLI out by
//! holding `<project>.cli.lock` alone, and that is the proof `killed_locks::exclusive_control_gen` needs. It must not
//! ask the system for the same lock again and take its own hold for somebody who reads.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::local::killed_locks::{self, FILE as RECORD};
use crate::local::mirror::{Area, MirrorError};
use crate::local::routes::tests::{World, world};
use crate::util;

const CLI_ENV: &str = "AF_TEST_LKR1M_CLI";

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

struct Copy {
    id: String,
    user: util::TestDir,
    base: PathBuf,
    mirror: PathBuf,
    index_lock: PathBuf,
    record: PathBuf,
}

impl Copy {
    async fn new(w: &mut World, name: &str) -> Self {
        let user = util::test_dir(name);
        put(&user, "a.txt", b"v1");
        let id = w.import(&user, Value::Null).await["id"].as_str().unwrap().to_string();
        let base = w.data.join("local").join(&id);
        let mirror = base.join("mirror");
        Self { index_lock: mirror.join(".git").join("index.lock"), record: base.join(RECORD), id, user, base, mirror }
    }

    fn folder(&self) -> String {
        self.user.to_string_lossy().into_owned()
    }

    fn proven(&self) -> bool {
        killed_locks::has_exclusive_control_for_test(&self.mirror)
    }

    /// What `worktree.rs` does around a git that is killed with its whole tree, and leaves `index.lock` behind.
    fn killed_git(&self) {
        let before = killed_locks::prepare_before_git(&self.mirror).unwrap();
        fs::write(&self.index_lock, b"left behind").unwrap();
        killed_locks::record_orphan_after_kill(&self.mirror, true, true, &before);
    }

    /// The record of a lock that was left behind before anybody came.
    fn orphan(&self, w: &World) {
        let _alone = lock::project(&w.data, &self.id).unwrap().unwrap();
        self.killed_git();
        assert!(self.index_lock.is_file() && self.record.is_file(), "the orphan must be on record");
    }

    fn cleared(&self) -> bool {
        killed_locks::clear_orphan_locks(&self.mirror);
        assert_eq!(self.index_lock.exists(), self.record.exists(), "the lock and its record go together");
        !self.index_lock.exists()
    }

    /// The lock of a killed git is not put on record; leaves nothing behind.
    fn assert_not_recorded(&self, why: &str) {
        self.killed_git();
        assert!(!self.record.exists(), "{why}");
        fs::remove_file(&self.index_lock).unwrap();
    }
}

/// The writer keeps everybody out: a lock left before is cleared, one left under its own hold is recorded and cleared.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_a_writer_that_keeps_everyone_out_proves_it_by_its_own_hold() {
    let mut w = world("lkr1m-own").await;
    let copy = Copy::new(&mut w, "lkr1m-own-user").await;
    copy.orphan(&w);

    let held = hold(&w.state, &copy.folder()).await.unwrap().expect("local project");
    assert!(holds_no_readers(&w.data, &copy.id));
    assert!(lock::try_no_cli(&w.data, &copy.id).unwrap().is_none(), "asking the system again meets the writer's own lock");
    assert!(copy.proven());
    assert!(copy.cleared(), "an orphan from before must be cleared under the writer's hold");

    copy.killed_git();
    assert!(copy.record.is_file(), "a lock left under the writer's hold must be recorded");
    assert!(copy.cleared());

    drop(held);
    assert!(!copy.proven(), "nobody holds the project any more");
}

/// The same with a real git that is stopped, once it has its lock, under the whole hold of a writer.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_a_real_git_killed_under_the_whole_hold_is_recorded_and_the_next_one_goes_on() {
    use crate::worktree::{self, Ended};
    let mut w = world("lkr1m-real").await;
    let copy = Copy::new(&mut w, "lkr1m-real-user").await;
    let held = hold(&w.state, &copy.folder()).await.unwrap().expect("local project");

    let attributes = copy.mirror.join(".git").join("info").join("attributes");
    let before = fs::read(&attributes).unwrap();
    fs::write(&attributes, "hang.txt filter=afslow\n").unwrap();
    let slow = ["config", "--local", "filter.afslow.clean", "node -e \"setInterval(()=>{},1000)\""];
    assert!(worktree::git(&copy.mirror, &slow).await.ok);
    put(&copy.mirror, "hang.txt", b"slow");
    let add = ["add", "--all", "--force", "--", "."];
    let mirror = copy.mirror.clone();
    let git = tokio::spawn(async move { worktree::git(&mirror, &add).await });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !copy.index_lock.exists() {
        assert!(Instant::now() < deadline && !git.is_finished(), "git never took its lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(crate::process::Registry::global().stop_in(&copy.mirror, Duration::from_secs(5)).await, 0);
    let out = git.await.unwrap();
    assert_eq!(out.ended, Ended::Stopped, "{out:?}");
    assert!(copy.index_lock.is_file() && copy.record.is_file(), "the lock of the killed git must be on record");

    fs::write(&attributes, before).unwrap();
    let out = worktree::git(&copy.mirror, &add).await;
    assert!(out.ok, "the next git of the same writer must go on: {out:?}");
    assert!(!copy.index_lock.exists() && !copy.record.exists());
    drop(held);
}

/// A step that found nobody keeping readers out does so itself (`mirror::ensure_no_readers`). That proves the same, but
/// it is no `Turn`: another step at the same time is still refused.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_a_step_that_keeps_everyone_out_itself_proves_it_but_lets_no_other_step_in() {
    let mut w = world("lkr1m-step").await;
    let copy = Copy::new(&mut w, "lkr1m-step-user").await;
    let area = Area::new(&copy.base, &copy.user).unwrap();
    copy.orphan(&w);

    let alone = lock::project(&w.data, &copy.id).unwrap().unwrap();
    mirror::out::mark_back(&area).await.expect("the step must clear the orphan and go on");
    assert!(!copy.index_lock.exists() && !copy.record.exists());

    let no_readers = lock::no_readers(&w.data, &copy.id).unwrap().unwrap();
    let no_cli = lock::try_no_cli(&w.data, &copy.id).unwrap().unwrap();
    let step = NoReadersGuard::of_step(&w.data, &copy.id, no_readers, no_cli);
    assert!(copy.proven());
    assert!(!holds_no_readers(&w.data, &copy.id), "a step is not the outer hold of a writer");
    let refused = mirror::out::mark_back(&area).await.unwrap_err();
    assert!(matches!(refused, MirrorError::Blocked(_)), "{refused:?}");

    drop(step);
    assert!(!keeps_clis_out(&w.data, &copy.id));
    assert!(copy.proven(), "the system is asked again");
    drop(alone);
    assert!(!copy.proven());
}

/// Nobody keeps readers out: the system is asked as before, whoever of this process or another holds the lock.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_without_that_hold_the_system_is_asked() {
    let mut w = world("lkr1m-asked").await;
    let copy = Copy::new(&mut w, "lkr1m-asked-user").await;
    let other = Copy::new(&mut w, "lkr1m-asked-other").await;
    let _alone = lock::project(&w.data, &copy.id).unwrap().unwrap();
    assert!(!keeps_clis_out(&w.data, &copy.id));
    assert!(copy.proven(), "nobody reads");
    assert!(lock::try_no_cli(&w.data, &copy.id).unwrap().is_some(), "the look gives the lock back");

    // The hold on another project says nothing about this one.
    let _writer = hold(&w.state, &other.folder()).await.unwrap().expect("local project");
    assert!(other.proven());
    let reads = lock::cli_shared(&w.data, &copy.id).unwrap();
    assert!(!copy.proven(), "somebody reads this one");
    copy.assert_not_recorded("somebody reads this one");
    drop(reads);
    assert!(copy.proven());
}

/// Stands in for another kernel whose supervisor CLI reads in the copy.
#[test]
fn lkr1m_other_process_cli() {
    let Some(spec) = std::env::var_os(CLI_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(4, '|');
    let mut next = || parts.next().unwrap();
    let (data, id, ready, stop) = (next(), next(), next(), next());
    let _reads = lock::cli_shared(Path::new(data), id).unwrap();
    fs::write(ready, b"1").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !Path::new(stop).is_file() {
        assert!(Instant::now() < deadline, "nobody said stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A CLI of another process reads: the dispatch goes on with the project's lock alone (`hold_or_keep`), and nothing is
/// recorded or cleared until that CLI has ended.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_a_cli_of_another_process_keeps_locks_from_being_recorded_and_cleared() {
    let mut w = world("lkr1m-other").await;
    let copy = Copy::new(&mut w, "lkr1m-other-user").await;
    let flags = util::test_dir("lkr1m-other-flags");
    let (ready, stop) = (flags.join("ready"), flags.join("stop"));
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "local::work::lkr1m_tests::lkr1m_other_process_cli"])
        .env(CLI_ENV, format!("{}|{}|{}|{}", w.data.display(), copy.id, ready.display(), stop.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.is_file() {
        assert!(child.try_wait().unwrap().is_none(), "the other process ended before it read");
        assert!(Instant::now() < deadline, "the other process never read");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (held, skipped) = hold_or_keep(&w.state, &copy.folder()).await.unwrap().expect("local project");
    assert!(matches!(skipped, Some((ReadersBusy::DirectCli, _))), "the CLI must be seen");
    assert!(lock::held_project_exclusive(&w.data, &copy.id).is_some(), "the project's lock is held all the same");
    assert!(!keeps_clis_out(&w.data, &copy.id));
    assert!(!copy.proven());
    copy.assert_not_recorded("a CLI of another process reads");
    // Any record would be dropped by a clearing that goes on: this one is not even looked at.
    fs::write(&copy.record, b"{not a record}").unwrap();
    killed_locks::clear_orphan_locks(&copy.mirror);
    assert_eq!(fs::read(&copy.record).unwrap(), b"{not a record}");
    fs::remove_file(&copy.record).unwrap();

    fs::write(&stop, b"1").unwrap();
    assert!(child.wait().await.unwrap().success());
    assert!(copy.proven(), "nobody reads any more: the system says so");
    drop(held);
}

/// A CLI of this process that starts while the writer keeps everyone out counts from its first moment: it waits, and
/// nothing is recorded or cleared, neither before it got in nor after.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_a_cli_of_this_process_comes_before_the_writers_own_hold() {
    let mut w = world("lkr1m-active").await;
    let copy = Copy::new(&mut w, "lkr1m-active-user").await;
    copy.orphan(&w);
    let held = hold(&w.state, &copy.folder()).await.unwrap().expect("local project");
    assert!(copy.proven());

    let (waits_tx, waits) = mpsc::channel();
    let _hook = lock::test_cli_shared_wait::arm(&w.data, &copy.id, move |_| {
        let _ = waits_tx.send(());
    });
    let mirror = copy.mirror.clone();
    let cli = tokio::spawn(async move { killed_locks::hold_direct_cli(&mirror).await });
    waits.recv_timeout(Duration::from_secs(10)).expect("the CLI must wait for the writer");
    assert_eq!(killed_locks::direct_cli_state_for_test(&w.data, &copy.id).0, 1);
    assert!(holds_no_readers(&w.data, &copy.id));
    assert!(!copy.proven(), "a CLI of this process is starting");
    assert!(!copy.cleared());

    drop(held);
    let reads = cli.await.unwrap().unwrap().expect("a CLI in the copy");
    let alone = lock::project(&w.data, &copy.id).unwrap().unwrap();
    assert!(!copy.proven() && !copy.cleared());
    drop(reads);
    assert!(copy.proven() && copy.cleared());
    drop(alone);
}

/// What was proven before git started counts only while it is the same hold and no CLI came in between.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_another_hold_or_a_cli_in_between_ends_the_proof() {
    let mut w = world("lkr1m-between").await;
    let copy = Copy::new(&mut w, "lkr1m-between-user").await;
    let lock_after = |before: &killed_locks::PreExisting| {
        fs::write(&copy.index_lock, b"whose is it").unwrap();
        killed_locks::record_orphan_after_kill(&copy.mirror, true, true, before);
        let recorded = copy.record.exists();
        fs::remove_file(&copy.index_lock).unwrap();
        recorded
    };

    let first = hold(&w.state, &copy.folder()).await.unwrap().expect("local project");
    let before = killed_locks::prepare_before_git(&copy.mirror).unwrap();
    drop(first);
    assert!(!lock_after(&before), "the hold was given back");
    let second = hold(&w.state, &copy.folder()).await.unwrap().expect("local project");
    assert!(copy.proven());
    assert!(!lock_after(&before), "it is another hold");

    // A CLI that was about to start and was given up under the same hold.
    let before = killed_locks::prepare_before_git(&copy.mirror).unwrap();
    let (waits_tx, waits) = mpsc::channel();
    let _hook = lock::test_cli_shared_wait::arm(&w.data, &copy.id, move |_| {
        let _ = waits_tx.send(());
    });
    let mirror = copy.mirror.clone();
    let cli = tokio::spawn(async move { killed_locks::hold_direct_cli(&mirror).await });
    waits.recv_timeout(Duration::from_secs(10)).expect("the CLI must wait for the writer");
    cli.abort();
    assert!(cli.await.unwrap_err().is_cancelled());
    assert_eq!(killed_locks::direct_cli_state_for_test(&w.data, &copy.id).0, 0);
    assert!(copy.proven(), "no CLI is there now");
    assert!(!lock_after(&before), "a CLI came in between");

    let before = killed_locks::prepare_before_git(&copy.mirror).unwrap();
    assert!(lock_after(&before), "the same hold, and no CLI in between");
    drop(second);
}

/// Who is kept from reading is told what goes on, as far as this process knows it.
#[tokio::test(flavor = "multi_thread")]
async fn lkr1m_who_may_not_read_is_told_whether_it_is_removed_or_updated() {
    let mut w = world("lkr1m-told").await;
    let copy = Copy::new(&mut w, "lkr1m-told-user").await;
    let (state, folder, id) = (w.state.clone(), copy.folder(), copy.id.clone());
    let project = registered(&state, &folder).await.unwrap().unwrap();
    let told = async || reading_folder(&state, &folder).await.unwrap_err();
    let updated = "程序正在更新这个本地文件夹项目里保存的那一份，现在不能读取，请稍后再试。";

    // A removal looks through the copy before it is a job.
    let removal = claim(&state, &project, true).await.unwrap();
    assert!(jobs::live(&id).running.is_none() && holds_no_readers(&w.data, &id));
    assert_eq!(told().await, "这个本地文件夹项目正在被移除，没有读取。");
    drop(removal);

    let writer = hold(&state, &folder).await.unwrap().expect("local project");
    assert_eq!(told().await, updated);
    drop(writer);

    let both = || (lock::no_readers(&w.data, &id).unwrap().unwrap(), lock::try_no_cli(&w.data, &id).unwrap().unwrap());
    let (no_readers, no_cli) = both();
    let step = NoReadersGuard::of_step(&w.data, &id, no_readers, no_cli);
    assert_eq!(told().await, updated);
    drop(step);

    // As another process has it: the lock says no more.
    let elsewhere = both();
    assert_eq!(told().await, "这个本地文件夹项目正在被移除或更新，现在不能读取，请稍后再试。");
    drop(elsewhere);
    assert!(reading_folder(&state, &folder).await.is_ok());
}
