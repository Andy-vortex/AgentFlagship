//! The locks between processes. "Another process" is a second handle where the test only asks who
//! holds what (an operating system lock belongs to the open file, not to the process), and a real
//! child process where it asks what a crash leaves behind.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use super::*;
use crate::util::test_dir;

const HOLDER: &str = "AO_TEST_LOCK_HOLDER";

fn files(data: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(data.join(DIR)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn one_holder_per_project_and_a_run_shows_to_the_others_until_it_ends() {
    let data = test_dir("lock-one");
    let none = HashSet::new();
    assert!(!others_work(&data, "p1", &none).unwrap(), "nothing was ever locked");
    let held = project(&data, "p1").unwrap().unwrap();
    assert!(project(&data, "p1").unwrap().is_none());
    assert!(project(&data, "p2").unwrap().is_some());
    drop(held);
    assert!(project(&data, "p1").unwrap().is_some());

    let working = run(&data, "p1", "run_../x").unwrap().unwrap();
    assert!(others_work(&data, "p1", &none).unwrap());
    assert!(!others_work(&data, "p1", &HashSet::from([run_file("p1", "run_../x")])).unwrap(), "its own run");
    assert!(!others_work(&data, "p2", &none).unwrap(), "a run of another project");
    drop(working);
    assert!(!others_work(&data, "p1", &none).unwrap());
    assert_eq!(files(&data), ["p1.lock", "p2.lock"], "a run's file goes with the run");
    forget_project(&data, "p1");
    assert_eq!(files(&data), ["p2.lock"]);
}

/// Not a test of its own: the process `a_killed_process_leaves_nothing_locked` starts and kills.
#[test]
fn holder() {
    let Some(data) = std::env::var_os(HOLDER) else { return };
    let data = PathBuf::from(data);
    let _held = (project(&data, "p1").unwrap().unwrap(), run(&data, "p1", "run_x").unwrap().unwrap());
    println!("\nHELD");
    loop {
        std::thread::park();
    }
}

#[test]
fn a_killed_process_leaves_nothing_locked() {
    let data = test_dir("lock-killed");
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "local::lock::tests::holder", "--nocapture"]).env(HOLDER, &*data);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // no console window
    }
    let mut child = command.spawn().unwrap();
    let held = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|line| line == "HELD");
    let seen = (project(&data, "p1").unwrap().is_none(), others_work(&data, "p1", &HashSet::new()).unwrap());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(held, "the other process did not get the locks");
    assert_eq!(seen, (true, true), "the other process's locks do not hold here");
    assert_eq!(files(&data).len(), 2, "a killed process cannot tidy up");
    assert!(project(&data, "p1").unwrap().is_some());
    assert!(!others_work(&data, "p1", &HashSet::new()).unwrap());
    assert_eq!(files(&data), ["p1.lock"]);
}

/// AM8: `FileLock::drop` must remove the `HELD_PROJECT_EXCLUSIVE` entry BEFORE unlocking the OS
/// file handle, so no concurrent thread/process can acquire the OS lock while this process still
/// appears to hold it.
#[test]
fn file_lock_drop_removes_exclusive_registration_before_unlock() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let data = test_dir("lock-drop-order");
    let held = project(&data, "p_am8").unwrap().expect("initial project lock");
    assert!(held_project_exclusive(&data, "p_am8").is_some(), "exclusive token must be registered while held");

    let hook_ran = Arc::new(AtomicBool::new(false));
    let hook_ran_cb = Arc::clone(&hook_ran);
    let data_cb = data.to_path_buf();
    let _hook = test_before_unlock::arm(move || {
        hook_ran_cb.store(true, Ordering::SeqCst);
        assert!(held_project_exclusive(&data_cb, "p_am8").is_none(), "AM8: HELD_PROJECT_EXCLUSIVE must be removed BEFORE File::unlock()");
        let lock_path = dir(&data_cb).join(project_file("p_am8"));
        assert!(
            try_file(&lock_path, false).unwrap().is_none(),
            "AM8: OS file lock must still be held at the hook right before File::unlock()"
        );
    });

    drop(held);
    assert!(hook_ran.load(Ordering::SeqCst), "AM8: drop hook must have executed");
    assert!(held_project_exclusive(&data, "p_am8").is_none());
    assert!(project(&data, "p_am8").unwrap().is_some(), "project lock must be re-acquirable after drop");
}
