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

/// Called by `create` right after the child was created, whatever it is: a contained child, a shim or the
/// guard of a macOS terminal. In a stand-in kernel that is to be killed at that point it names the child
/// and never returns (and keeps the spawn lock); everywhere else it does nothing.
pub(in crate::process) fn hold_after_creation(pid: u32) {
    super::spawn_lock::seen_at_creation();
    // A kernel that is killed while its children are at work gets past every start (`at_work`).
    if std::env::var(HOW).map_or(true, |how| how == "setup" || how == "terminal") {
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

/// `text` with every comment and the contents of every string and character literal blanked, so that
/// only code is left.
pub(crate) fn code_only(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let starts = |at: usize, what: &str| what.chars().enumerate().all(|(i, c)| chars.get(at + i) == Some(&c));
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let end = if starts(at, "//") {
            (at..chars.len()).find(|&i| chars[i] == '\n').unwrap_or(chars.len())
        } else if starts(at, "/*") {
            let (mut depth, mut i) = (1, at + 2);
            while depth > 0 && i < chars.len() {
                let (step, change) = if starts(i, "/*") {
                    (2, 1)
                } else if starts(i, "*/") {
                    (2, -1)
                } else {
                    (1, 0)
                };
                i += step;
                depth += change;
            }
            i
        } else if chars[at] == '"' {
            // Raw when an `r` that is not the end of a longer name stands before the `#`s.
            let hashes = chars[..at].iter().rev().take_while(|&&c| c == '#').count();
            let before: Vec<char> = chars[..at - hashes].iter().rev().take_while(|&&c| word(c)).copied().collect();
            let raw = matches!(before[..], ['r'] | ['r', 'b' | 'c']);
            let mut i = at + 1;
            while i < chars.len() {
                if !raw && chars[i] == '\\' {
                    i += 1;
                } else if chars[i] == '"' && (!raw || (1..=hashes).all(|n| chars.get(i + n) == Some(&'#'))) {
                    break;
                }
                i += 1;
            }
            i + 1
        } else if chars[at] == '\'' && chars.get(at + 1) == Some(&'\\') {
            (at + 3..chars.len()).find(|&i| chars[i] == '\'').map_or(chars.len(), |i| i + 1)
        } else if chars[at] == '\'' && chars.get(at + 2) == Some(&'\'') {
            at + 3
        } else {
            // Code; also the quote of a lifetime.
            out.push(chars[at]);
            at += 1;
            continue;
        };
        let end = end.min(chars.len());
        out.extend(chars[at..end].iter().map(|&c| if c == '\n' { '\n' } else { ' ' }));
        at = end;
    }
    out
}

/// The methods called one after another on the result of the call whose arguments `code` starts with.
fn calls_on_the_result(code: &str) -> Vec<&str> {
    /// What follows the parentheses that `code` starts with.
    fn after_arguments(code: &str) -> Option<&str> {
        let mut depth = 0;
        for (at, c) in code.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return code.starts_with('(').then(|| &code[at + 1..]);
            }
        }
        None
    }
    let mut names = Vec::new();
    let mut rest = after_arguments(code);
    while let Some(call) = rest.and_then(|r| r.trim_start().strip_prefix('.')) {
        let call = call.trim_start();
        let name = call.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap();
        rest = after_arguments(call[name.len()..].trim_start());
        if rest.is_some() {
            names.push(name);
        }
    }
    names
}

/// Whether each `Spec::new` in `text`, outside its tests, is itself told `.contain_subtree()`.
fn specs_contained(text: &str) -> Vec<bool> {
    let code = code_only(&text.replace("\r\n", "\n"));
    let code = code.split("#[cfg(test)]\nmod tests {").next().unwrap();
    let new = "Spec::new";
    code.match_indices(new)
        .filter(|(at, _)| !code[..*at].ends_with("Pty"))
        .map(|(at, _)| calls_on_the_result(&code[at + new.len()..]).contains(&"contain_subtree"))
        .collect()
}

#[test]
fn only_a_call_on_the_spec_itself_counts_as_contained() {
    for contained in [
        "let s = Spec::new(a, [\")\", \"x\"]).env(f(b)).contain_subtree();",
        "Spec::new(a, b)\n    // why\n    .cwd(c) /* and /* so */ on */\n    .contain_subtree()\n}",
        "Spec::new('\"', '\\'').limit(1).contain_subtree();",
        "Spec::new(r#\"a \" b\"#, b).contain_subtree();",
        "fn f<'a>(x: &'a str) { Spec::new(x, b).contain_subtree(); }",
    ] {
        assert_eq!(specs_contained(contained), [true], "{contained}");
    }
    for not in [
        "Spec::new(a, b).env(c); // .contain_subtree()",
        "Spec::new(a, b)\n    // .contain_subtree()\n    .env(c);",
        "Spec::new(a, b) /* .contain_subtree() */ .env(c);",
        "Spec::new(a, \".contain_subtree()\").env(c);",
        "Spec::new(a, r#\"\" .contain_subtree() \"#).env(c);",
        "Spec::new(a, other.contain_subtree()).env(c);",
        "Spec::new(a, b).env(c); other.contain_subtree();",
        "Spec::new(a, b).contain_subtree;",
    ] {
        assert_eq!(specs_contained(not), [false], "{not}");
    }
    assert!(specs_contained("PtySpec::new(a); // Spec::new(b)\n#[cfg(test)]\nmod tests { fn t() { Spec::new(c) } }").is_empty());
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
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let specs = specs_contained(&std::fs::read_to_string(&path).unwrap());
            found.extend(specs.into_iter().map(|contained| (file.clone(), contained)));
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
