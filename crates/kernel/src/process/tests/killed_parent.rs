//! The kernel is killed while it is starting a child: right after the system created the child and
//! before the kernel did anything more with it. Nothing may stay behind. On Windows a child left at
//! that point is suspended for good and keeps its working folder in use.
//!
//! The process that is killed is never the test process: the test starts this test binary again as a
//! stand-in kernel, which stops at [`hold_after_creation`] and stays there until the test kills it.

use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command};

/// Set on the stand-in kernel: how it creates its child.
const HOW: &str = "AF_KERNEL_TEST_KILLED_PARENT";
/// Starts the line on which the stand-in kernel names the child it has just created.
const CREATED: &str = "CREATED ";
const LIMIT: Duration = Duration::from_secs(30);

/// Called by `start_contained` right after the child was created. In the stand-in kernel it names the
/// child and never returns; everywhere else it does nothing.
pub(in crate::process) fn hold_after_creation(pid: u32) {
    if std::env::var_os(HOW).is_none() {
        return;
    }
    // On a line of its own, whatever the test harness wrote before.
    println!("\n{CREATED}{pid}");
    loop {
        std::thread::park();
    }
}

/// A child that ends once its standard input closes. The stand-in kernel holds the other end.
fn child() -> Command {
    let mut command = Command::new(node_path());
    command.args(["-e", "process.stdin.resume()"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Not a test of its own: the body of the stand-in kernel. Does nothing in a normal run.
#[test]
fn stand_in_kernel_entry() {
    let Some(how) = std::env::var_os(HOW) else { return };
    match how.to_str() {
        Some("start_contained") => {
            let _ = start_contained(child());
        }
        // Any other way to create a process, after the setup `main` does: nothing but `init_process`
        // protects this one.
        #[cfg(windows)]
        Some("init_process") => {
            use std::os::windows::process::CommandExt;
            crate::containment::init_process();
            let mut child =
                child().creation_flags(contain::windows::CREATE_NO_WINDOW | contain::windows::CREATE_SUSPENDED).spawn().unwrap();
            hold_after_creation(child.id());
            let _ = child.wait();
        }
        other => panic!("unknown way {other:?}"),
    }
    panic!("the stand-in kernel went past the point it should be killed at");
}

/// Ends the stand-in kernel, pass or fail.
struct StandIn(Child);

impl StandIn {
    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.end();
    }
}

/// Starts the stand-in kernel and returns once it has created its child. The child is pinned while
/// its parent still holds it, and ended when the [`Watched`] is dropped.
fn stand_in(how: &str) -> (StandIn, Watched, u32) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["process::tests::killed_parent::stand_in_kernel_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env(HOW, how)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, contain::windows::CREATE_NO_WINDOW);
    let mut kernel = StandIn(command.spawn().unwrap());
    let output = BufReader::new(kernel.0.stdout.take().unwrap());
    let pid = output
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.strip_prefix(CREATED).map(|pid| pid.parse::<u32>().unwrap()))
        .expect("the stand-in kernel created its child");
    let child = Watched::new(pid);
    (kernel, child, pid)
}

fn ends(child: &Watched) -> bool {
    #[cfg(windows)]
    {
        child.process.wait(LIMIT)
    }
    #[cfg(unix)]
    {
        let start = Instant::now();
        while child.alive() && start.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(25));
        }
        !child.alive()
    }
}

/// Windows: the child is suspended and not in its own Job yet. POSIX: it already leads its own group
/// and runs, so it sees its input close and ends by itself.
#[test]
fn a_kernel_killed_right_after_creating_a_child_leaves_nothing_behind() {
    let (mut kernel, child, pid) = stand_in("start_contained");
    assert!(child.alive(), "the child exists when the kernel is killed");
    #[cfg(unix)]
    {
        let table = contain::posix::process_table().unwrap();
        let entry = table.entries.iter().find(|e| e.pid == pid).expect("the child is listed");
        assert_eq!(entry.pgid, pid, "contained before the kernel did anything more");
    }
    #[cfg(windows)]
    assert_eq!(contain::windows::toolhelp::threads_of(pid).unwrap().len(), 1, "only the main thread, which never ran");
    kernel.end();
    assert!(ends(&child), "the child (pid {pid}) is still there after its kernel was killed");
}

/// The setup in `main` covers children that do not go through `start_contained` (terminals).
#[cfg(windows)]
#[test]
fn a_child_created_any_other_way_ends_with_the_kernel_too() {
    let (mut kernel, child, pid) = stand_in("init_process");
    assert!(child.alive(), "the child exists when the kernel is killed");
    kernel.end();
    assert!(ends(&child), "the child (pid {pid}) is still there after its kernel was killed");
}
