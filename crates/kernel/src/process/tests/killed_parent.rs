//! The kernel is killed while it is starting a child: right after the system created the child and
//! before the kernel did anything more with it. Nothing may stay behind. On Windows a child left at
//! that point is suspended for good and keeps its working folder in use. And it is killed while its
//! children are at work (Unix, below).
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
        #[cfg(unix)]
        Some(how) => at_work(how),
        #[cfg(windows)]
        other => panic!("unknown way {other:?}"),
        #[cfg(unix)]
        None => panic!("unknown way {how:?}"),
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

// ---------------------------------------------------------------------------------------------
// The kernel is killed while its children are at work (PK2). On Windows every child is in the
// kernel's own Job (above); on Unix somebody has to notice.

/// The folder of the stand-in kernel's child.
#[cfg(unix)]
const FOLDER: &str = "AF_KERNEL_TEST_KILLED_PARENT_FOLDER";

/// Stands for what a check, a setup command or a member CLI starts: ignores the polite signals, has a
/// child, and another one that left the session and the process group.
#[cfg(unix)]
const TREE: &str = r#"
const fs = require('fs'), { spawn } = require('child_process');
for (const s of ['SIGHUP', 'SIGTERM', 'SIGINT']) process.on(s, () => {});
const keep = "for (const s of ['SIGHUP','SIGTERM','SIGINT']) process.on(s,()=>{});" +
  "require('fs').writeFileSync(process.argv[1]+'.tmp',''+process.pid);require('fs').renameSync(process.argv[1]+'.tmp',process.argv[1]);" +
  "setInterval(()=>{},1000)";
spawn(process.execPath, ['-e', keep, __dirname + '/child'], { stdio: 'ignore' });
spawn(process.execPath, ['-e', keep, __dirname + '/far'], { stdio: 'ignore', detached: true });
const parent = process.ppid;
fs.writeFileSync(__dirname + '/root.tmp', '' + process.pid);
fs.renameSync(__dirname + '/root.tmp', __dirname + '/root');
setInterval(() => { if (process.ppid !== parent) fs.writeFileSync(__dirname + '/outlived', ''); }, 50);
"#;

#[cfg(unix)]
fn at_work(how: &str) -> ! {
    let folder = PathBuf::from(std::env::var_os(FOLDER).unwrap());
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        match how {
            // The real way of a setup command; the other callers are held to the same flag below.
            "setup" => {
                let command = crate::consent::Command { name: "setup".into(), command: "node tree.js".into() };
                let notes = crate::worktree::run_setup_commands(&folder, &[command]).await;
                panic!("the command ended before the kernel was killed: {notes:?}");
            }
            "terminal" => {
                let manager = crate::pty::PtyManager::new(Arc::new(|_| {}));
                let spec = crate::pty::PtySpec::new("t", "s", "node", vec!["tree.js".into()], &folder);
                manager.create(spec).unwrap();
                std::future::pending::<()>().await;
            }
            // Like git: `hold_after_creation` keeps the kernel here, the child runs.
            "without_shim" => {
                let _ = spawn(Spec::new("node", ["tree.js"]).cwd(&folder));
            }
            other => panic!("unknown way {other:?}"),
        }
    });
    panic!("the stand-in kernel went past the point it should be killed at");
}

/// A stand-in kernel with a [`TREE`] at work.
#[cfg(unix)]
struct AtWork {
    kernel: StandIn,
    /// The root, its child and the one that left the group.
    tree: [Watched; 3],
    /// Everything the kernel itself started: the shim, or the guard and the root.
    started: Vec<Watched>,
    folder: PathBuf,
}

#[cfg(unix)]
impl AtWork {
    fn start(how: &str) -> AtWork {
        let folder = std::env::temp_dir().join(format!("af-killed-{how}-{}", crate::util::uuid_prefix(12)));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("tree.js"), TREE).unwrap();
        let kernel = Command::new(std::env::current_exe().unwrap())
            .args(["process::tests::killed_parent::stand_in_kernel_entry", "--exact", "--nocapture", "--test-threads=1"])
            .env(HOW, how)
            .env(FOLDER, &folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let kernel = StandIn(kernel);
        let tree = ["root", "child", "far"].map(|name| {
            assert!(until(|| folder.join(name).exists()), "{name} runs");
            Watched::new(std::fs::read_to_string(folder.join(name)).unwrap().parse().unwrap())
        });
        let table = contain::posix::process_table().unwrap();
        let started = table.entries.iter().filter(|e| e.ppid == kernel.0.id()).map(|e| Watched { id: e.identity() }).collect();
        AtWork { kernel, tree, started, folder }
    }
}

#[cfg(unix)]
impl Drop for AtWork {
    fn drop(&mut self) {
        self.kernel.end();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[cfg(unix)]
fn until(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() >= LIMIT {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

#[cfg(unix)]
fn a_killed_kernel_takes_along(how: &str) {
    let mut other = StandIn(Command::new(node_path()).args(["-e", "setInterval(()=>{},1000)"]).stdin(Stdio::null()).spawn().unwrap());
    let mut work = AtWork::start(how);
    assert!(work.tree.iter().all(Watched::alive), "the tree runs when the kernel is killed");
    work.kernel.end();
    for (process, name) in work.tree.iter().zip(["the root", "its child", "the one that left the process group"]) {
        assert!(ends(process), "{name} (pid {}) is still there after its kernel was killed", process.id.pid);
    }
    // Whoever does the ending has left as well, so nobody is signalled any more.
    for process in &work.started {
        assert!(ends(process), "pid {}, started by the kernel, is still there", process.id.pid);
    }
    let table = contain::posix::process_table().unwrap();
    let entry = table.entries.iter().find(|e| e.pid == other.0.id()).expect("listed");
    assert!(!entry.zombie && !entry.stopped, "a process that is not the kernel's was signalled: {entry:?}");
    other.end();
}

#[cfg(unix)]
#[test]
fn a_killed_kernel_takes_its_setup_command_along() {
    a_killed_kernel_takes_along("setup");
}

/// Linux: the shim on the terminal. macOS: the guard beside it.
#[cfg(unix)]
#[test]
fn a_killed_kernel_takes_its_terminals_along() {
    a_killed_kernel_takes_along("terminal");
}

/// What the shim is for: a child started without it goes on once the kernel is dead. Git is started
/// this way on purpose (platforms.md item 15).
#[cfg(unix)]
#[test]
fn a_child_started_without_the_shim_outlives_its_kernel() {
    let mut work = AtWork::start("without_shim");
    work.kernel.end();
    assert!(until(|| work.folder.join("outlived").exists()), "the child noticed that its kernel is gone, and runs");
    assert!(work.tree.iter().all(Watched::alive));
}

/// Every caller of the process layer in the product is either contained or one of the exceptions that
/// [`Spec::contain_subtree`] gives the reasons for.
#[test]
fn only_git_and_version_probes_start_without_the_shim() {
    fn visit(dir: &Path, found: &mut Vec<(String, bool)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    visit(&path, found);
                }
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            let text = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
            for (at, _) in text.match_indices("Spec::new(") {
                if text[..at].ends_with("Pty") {
                    continue;
                }
                let rest = &text[at..];
                let end = [rest.find(';'), rest.find("\n}")].into_iter().flatten().min().unwrap_or(rest.len());
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
                let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                found.push((file, rest[..end].contains(".contain_subtree()")));
            }
        }
    }
    let mut found = Vec::new();
    visit(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    found.sort();
    let files = |contained: bool| found.iter().filter(|(_, c)| *c == contained).map(|(f, _)| f.as_str()).collect::<Vec<_>>();
    assert_eq!(files(false), ["cli.rs", "process/git.rs"]);
    assert_eq!(
        files(true),
        [
            "consent.rs",
            "install.rs",
            "orchestrator/direct.rs",
            "orchestrator/planner.rs",
            "orchestrator/preflight.rs",
            "orchestrator/review.rs",
            "worktree.rs"
        ]
    );
}
